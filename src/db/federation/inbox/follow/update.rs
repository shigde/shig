use crate::{
    db::error::{DbError, DbResult},
    models::federation::{
        activities::{follow::Follow, follow_response::FollowResponse},
        actors::LocalActor,
        inbox::follow::FollowDecision,
    },
};
use activitypub_federation::protocol::context::WithContext;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Bool, Integer, Nullable, Text},
};
use url::Url;

#[derive(Debug, PartialEq, Eq)]
pub enum DecisionOutcome {
    Updated,
    Unchanged,
    NotFound,
    Conflict,
    Forbidden,
}

#[derive(QueryableByName)]
struct Administrator {
    #[diesel(sql_type = Integer)]
    user_role_id: i32,
    #[diesel(sql_type = Bool)]
    active: bool,
}

#[derive(QueryableByName)]
struct Source {
    #[diesel(sql_type = Text)]
    activity_id: String,
    #[diesel(sql_type = Text)]
    status: String,
    #[diesel(sql_type = Text)]
    follower_iri: String,
    #[diesel(sql_type = Nullable<Text>)]
    inbox: Option<String>,
}

/// Decision and immutable response are committed together; replay never replaces either.
pub fn decide(
    conn: &mut PgConnection,
    id: i64,
    administrator: i32,
    decision: FollowDecision,
    local: &LocalActor,
) -> DbResult<DecisionOutcome> {
    conn.transaction(|conn| {
        let admin = diesel::sql_query("SELECT user_role_id, active FROM users WHERE id=$1 FOR SHARE")
            .bind::<Integer, _>(administrator).get_result::<Administrator>(conn).optional()?;
        if !admin.is_some_and(|admin| admin.active && admin.user_role_id == crate::db::user_roles::Role::Admin.val()) {
            return Ok(DecisionOutcome::Forbidden);
        }
        let source = diesel::sql_query(
            "SELECT r.activity_id, r.status, a.actor_iri AS follower_iri,
                    COALESCE(a.shared_inbox_iri, a.inbox_iri) AS inbox
             FROM federation_follow_requests r JOIN actors a ON a.id=r.follower_actor_id
             JOIN instances i ON i.actor_id=r.target_actor_id AND i.is_home
             WHERE r.id=$1 AND r.target_actor_id=$2 FOR UPDATE OF r",
        ).bind::<BigInt, _>(id).bind::<Integer, _>(local.actor_id).get_result::<Source>(conn).optional()?;
        let Some(source) = source else { return Ok(DecisionOutcome::NotFound); };
        let status = match decision { FollowDecision::Accept => "accepted", FollowDecision::Reject => "rejected" };
        if source.status != "pending" {
            return Ok(if source.status == status { DecisionOutcome::Unchanged } else { DecisionOutcome::Conflict });
        }
        // Validate the existing local key before committing a decision that needs a signature.
        crate::models::federation::actors::SigningActor::load(conn, local)?;
        let parse = |value: &str| Url::parse(value).map_err(|_| DbError::from("Invalid stored Follow URL"));
        let follow = Follow {
            id: parse(&source.activity_id)?, actor: parse(&source.follower_iri)?.into(),
            object: local.id.clone(), _kind: Default::default(),
        };
        let response_id = local.id.join(&format!("/federation/activities/{}", uuid::Uuid::new_v4()))
            .map_err(|_| DbError::from("Invalid local response ID"))?;
        let response = WithContext::new_default(FollowResponse::new(response_id.clone(), local.id.clone(), decision, follow));
        let payload = serde_json::to_string(&response).map_err(|_| DbError::from("Could not serialize Follow response"))?;
        let inbox = source.inbox.ok_or_else(|| DbError::from("Follower has no inbox"))?;
        let inbox_url = parse(&inbox)?;
        if !matches!(inbox_url.scheme(), "https" | "http") || inbox_url.domain().is_none()
            || !inbox_url.username().is_empty() || inbox_url.password().is_some() || inbox_url.fragment().is_some()
        { return Err(DbError::from("Invalid stored follower inbox")); }
        diesel::sql_query("UPDATE federation_follow_requests SET status=$2, decided_at=timezone('UTC', now()), decided_by_user_id=$3 WHERE id=$1")
            .bind::<BigInt, _>(id).bind::<Text, _>(status).bind::<Integer, _>(administrator).execute(conn)?;
        diesel::sql_query("INSERT INTO federation_follow_responses (request_id, activity_id, payload, inbox) VALUES ($1,$2,$3,$4)")
            .bind::<BigInt, _>(id).bind::<Text, _>(response_id.as_str()).bind::<Text, _>(payload).bind::<Text, _>(inbox).execute(conn)?;
        Ok(DecisionOutcome::Updated)
    })
}
