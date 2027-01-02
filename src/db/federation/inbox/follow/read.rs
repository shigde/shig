use crate::{
    db::{
        actors::ActorType,
        error::{DbError, DbResult},
    },
    models::federation::inbox::follow::{
        FollowRequest, FollowRequestActor, FollowRequestPage, FollowRequestStatus,
    },
};
use chrono::NaiveDateTime;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Integer, Nullable, Text, Timestamp},
};
use url::Url;

const PAGE_SIZE: i64 = 50;

#[derive(serde::Serialize)]
pub struct FollowerPage {
    followers: Vec<FollowRequestActor>,
    total: i64,
    offset: i64,
    limit: i64,
}

pub fn list_followers(conn: &mut PgConnection, offset: i64) -> DbResult<FollowerPage> {
    #[derive(QueryableByName)]
    struct FollowerRow {
        #[diesel(sql_type = Text)]
        actor_iri: String,
        #[diesel(sql_type = Text)]
        preferred_username: String,
        #[diesel(sql_type = Text)]
        actor_type: String,
    }

    const ACCEPTED: &str = "FROM actors a WHERE EXISTS (
        SELECT 1 FROM federation_follow_requests r
        JOIN instances i ON i.actor_id = r.target_actor_id AND i.is_home
        WHERE r.follower_actor_id = a.id AND r.status = 'accepted'
          AND r.verified_instance_inbox IS NOT NULL AND a.actor_type = 'Application'
    )";

    conn.build_transaction().read_only().repeatable_read().run(|conn| {
        let total = diesel::sql_query(format!("SELECT count(*) AS total {ACCEPTED}"))
            .get_result::<Count>(conn)?.total;
        let rows = diesel::sql_query(format!(
            "SELECT a.actor_iri, a.preferred_username, a.actor_type {ACCEPTED}
             ORDER BY a.actor_iri LIMIT $1 OFFSET $2"
        ))
        .bind::<BigInt, _>(PAGE_SIZE)
        .bind::<BigInt, _>(offset)
        .load::<FollowerRow>(conn)?;
        let followers = rows.into_iter().map(|row| {
            let id = parse_url(&row.actor_iri)?;
            Ok(FollowRequestActor {
                domain: id.host_str().expect("validated host").to_owned(),
                id,
                preferred_username: row.preferred_username,
                actor_type: ActorType::try_from(row.actor_type.as_str())?.into(),
            })
        }).collect::<DbResult<Vec<_>>>()?;
        Ok(FollowerPage { followers, total, offset, limit: PAGE_SIZE })
    })
}

#[derive(QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    total: i64,
}

#[derive(QueryableByName)]
struct RequestRow {
    #[diesel(sql_type = BigInt)]
    id: i64,
    #[diesel(sql_type = Text)]
    activity_id: String,
    #[diesel(sql_type = Text)]
    follower_iri: String,
    #[diesel(sql_type = Text)]
    preferred_username: String,
    #[diesel(sql_type = Text)]
    actor_type: String,
    #[diesel(sql_type = Text)]
    target_iri: String,
    #[diesel(sql_type = Text)]
    status: String,
    #[diesel(sql_type = Timestamp)]
    created_at: NaiveDateTime,
    #[diesel(sql_type = Nullable<Timestamp>)]
    decided_at: Option<NaiveDateTime>,
    #[diesel(sql_type = Nullable<Integer>)]
    decided_by_user_id: Option<i32>,
}

fn parse_url(value: &str) -> DbResult<Url> {
    let url = Url::parse(value).map_err(|error| DbError::from(error.to_string()))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(DbError::from("Invalid stored federation URL"));
    }
    Ok(url)
}

impl TryFrom<RequestRow> for FollowRequest {
    type Error = DbError;

    fn try_from(row: RequestRow) -> DbResult<Self> {
        let id = parse_url(&row.follower_iri)?;
        let domain = id.host_str().expect("validated host").to_owned();
        let status = match row.status.as_str() {
            "pending" => FollowRequestStatus::Pending,
            "accepted" => FollowRequestStatus::Accepted,
            "rejected" => FollowRequestStatus::Rejected,
            _ => return Err(DbError::from("Invalid stored Follow request status")),
        };
        Ok(Self {
            id: row.id,
            activity_id: parse_url(&row.activity_id)?,
            follower: FollowRequestActor {
                id,
                domain,
                preferred_username: row.preferred_username,
                actor_type: ActorType::try_from(row.actor_type.as_str())?.into(),
            },
            target_actor_id: parse_url(&row.target_iri)?,
            status,
            created_at: row.created_at.and_utc(),
            decided_at: row.decided_at.map(|date| date.and_utc()),
            decided_by_user_id: row.decided_by_user_id,
            delivery: None,
        })
    }
}

pub fn find(conn: &mut PgConnection, id: i64) -> DbResult<Option<FollowRequest>> {
    conn.build_transaction()
        .read_only()
        .repeatable_read()
        .run(|conn| {
            let row = diesel::sql_query(
                "SELECT r.id, r.activity_id, follower.actor_iri AS follower_iri,
                follower.preferred_username, follower.actor_type,
                target.actor_iri AS target_iri, r.status, r.created_at,
                r.decided_at, r.decided_by_user_id
         FROM federation_follow_requests r
         JOIN actors follower ON follower.id = r.follower_actor_id
         JOIN actors target ON target.id = r.target_actor_id
         JOIN instances i ON i.actor_id = target.id AND i.is_home
         WHERE r.id=$1 AND r.verified_instance_inbox IS NOT NULL AND follower.actor_type='Application'",
            )
            .bind::<BigInt, _>(id)
            .get_result::<RequestRow>(conn)
            .optional()?;
            row.map(|row| {
                let mut request = FollowRequest::try_from(row)?;
                request.delivery = crate::db::federation::outbox::follow::read::find(conn, id)?;
                Ok(request)
            })
            .transpose()
        })
}

pub fn accepted_followers(
    conn: &mut PgConnection,
    target: i32,
    offset: i64,
) -> DbResult<(Vec<Url>, i64)> {
    #[derive(QueryableByName)]
    struct Follower {
        #[diesel(sql_type = Text)]
        actor_iri: String,
    }
    conn.build_transaction().read_only().repeatable_read().run(|conn| {
        let total = diesel::sql_query("SELECT count(DISTINCT follower_actor_id) AS total FROM federation_follow_requests r JOIN actors a ON a.id=r.follower_actor_id WHERE r.target_actor_id=$1 AND r.status='accepted' AND r.verified_instance_inbox IS NOT NULL AND a.actor_type='Application'")
            .bind::<Integer, _>(target).get_result::<Count>(conn)?.total;
        let rows = diesel::sql_query("SELECT a.actor_iri FROM actors a WHERE a.actor_type='Application' AND EXISTS (SELECT 1 FROM federation_follow_requests r WHERE r.follower_actor_id=a.id AND r.target_actor_id=$1 AND r.status='accepted' AND r.verified_instance_inbox IS NOT NULL) ORDER BY a.actor_iri LIMIT $2 OFFSET $3")
            .bind::<Integer, _>(target).bind::<BigInt, _>(PAGE_SIZE).bind::<BigInt, _>(offset).load::<Follower>(conn)?;
        Ok((rows.into_iter().map(|row| parse_url(&row.actor_iri)).collect::<DbResult<Vec<_>>>()?, total))
    })
}

/// List pending requests to the home instance, oldest first, without actor secrets.
pub fn list_pending(conn: &mut PgConnection, offset: i64) -> DbResult<FollowRequestPage> {
    if offset < 0 {
        return Err(DbError::from("Follow request offset must not be negative"));
    }
    // Count and page use the same snapshot if new requests arrive concurrently.
    conn.build_transaction()
        .read_only()
        .repeatable_read()
        .run(|conn| {
            let total = diesel::sql_query(
                "SELECT count(*) AS total FROM federation_follow_requests r
             JOIN instances i ON i.actor_id = r.target_actor_id AND i.is_home
             JOIN actors follower ON follower.id = r.follower_actor_id
             WHERE r.status = 'pending' AND r.verified_instance_inbox IS NOT NULL AND follower.actor_type='Application'",
            )
            .get_result::<Count>(conn)?
            .total;
            let rows = diesel::sql_query(
                "SELECT r.id, r.activity_id, follower.actor_iri AS follower_iri,
                    follower.preferred_username, follower.actor_type,
                    target.actor_iri AS target_iri, r.status, r.created_at,
                    r.decided_at, r.decided_by_user_id
             FROM federation_follow_requests r
             JOIN actors follower ON follower.id = r.follower_actor_id
             JOIN actors target ON target.id = r.target_actor_id
             JOIN instances i ON i.actor_id = target.id AND i.is_home
             WHERE r.status = 'pending' AND r.verified_instance_inbox IS NOT NULL AND follower.actor_type='Application'
             ORDER BY r.created_at ASC, r.id ASC LIMIT $1 OFFSET $2",
            )
            .bind::<BigInt, _>(PAGE_SIZE)
            .bind::<BigInt, _>(offset)
            .load::<RequestRow>(conn)?;
            let requests = rows
                .into_iter()
                .map(FollowRequest::try_from)
                .collect::<DbResult<Vec<_>>>()?;
            Ok(FollowRequestPage {
                requests,
                total,
                offset,
                limit: PAGE_SIZE,
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(status: &str) -> RequestRow {
        RequestRow {
            id: 1,
            activity_id: "https://remote.example/follow/1".into(),
            follower_iri: "https://remote.example/accounts/remote".into(),
            preferred_username: "remote".into(),
            actor_type: "Application".into(),
            target_iri: "https://example.org/federation/accounts/shig".into(),
            status: status.into(),
            created_at: chrono::DateTime::from_timestamp(0, 0).unwrap().naive_utc(),
            decided_at: None,
            decided_by_user_id: None,
        }
    }

    #[test]
    fn follow_request_rows_map_status_identity_and_utc_without_actor_secrets() {
        for (value, status) in [
            ("pending", FollowRequestStatus::Pending),
            ("accepted", FollowRequestStatus::Accepted),
            ("rejected", FollowRequestStatus::Rejected),
        ] {
            let request = FollowRequest::try_from(row(value)).unwrap();
            assert_eq!(request.status, status);
            let json = serde_json::to_value(request).unwrap();
            assert_eq!(json["status"], value);
            assert_eq!(json["follower"]["domain"], "remote.example");
            assert_eq!(json["follower"]["actor_type"], "Application");
            assert_eq!(json["follower"].as_object().unwrap().len(), 4);
            assert_eq!(json["created_at"], "1970-01-01T00:00:00Z");
            assert_eq!(
                serde_json::from_value::<FollowRequestStatus>(json["status"].clone()).unwrap(),
                status
            );
        }
        assert!(FollowRequest::try_from(row("unexpected")).is_err());
        let mut invalid = row("pending");
        invalid.actor_type = "CustomActor".into();
        assert!(FollowRequest::try_from(invalid).is_err());
        let mut invalid = row("pending");
        invalid.follower_iri = "file:///actor".into();
        assert!(FollowRequest::try_from(invalid).is_err());
    }
}
