use super::search::{domain_url, resolve_follow_target, TIMEOUT};
use crate::{
    api::admin::require_admin,
    db::{federation::following, DbPool},
    models::{
        auth::session::Session, error::ApiError, federation::context::FederationContext,
        http::response::Body,
    },
};
use activitypub_federation::config::FederationConfig;
use actix_web::{get, post, web, HttpResponse};
use diesel::Connection;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
pub struct FollowServer {
    domain: String,
    actor_id: Option<url::Url>,
}

#[derive(Deserialize)]
pub struct FollowingQuery {
    #[serde(default)]
    offset: i64,
    confirmed: Option<bool>,
}

#[derive(Serialize)]
struct FollowingEntry {
    name: String,
    domain: String,
    status: String,
}

impl From<following::Following> for FollowingEntry {
    fn from(row: following::Following) -> Self {
        Self {
            name: row.name,
            domain: row.domain,
            status: row.status,
        }
    }
}

#[derive(Serialize)]
struct FollowingResponse {
    following: Vec<FollowingEntry>,
    offset: i64,
    next_offset: Option<i64>,
}

#[post("/federation/following")]
pub async fn follow_server(
    session: web::ReqData<Session>,
    config: web::Data<Option<FederationConfig<FederationContext>>>,
    input: web::Json<FollowServer>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    let config = config
        .get_ref()
        .as_ref()
        .ok_or_else(|| ApiError::ServiceUnavailable {
            error_message: "Federation is disabled".into(),
        })?;
    let data = config.to_request_data();
    let base = domain_url(&input.domain).ok_or_else(|| ApiError::BadRequest {
        error_message: "Enter a public domain".into(),
    })?;
    if base.host_str() == data.local.id.host_str() {
        return Err(ApiError::BadRequest {
            error_message: "Cannot follow this server itself".into(),
        });
    }
    let (server, actor, inbox) = tokio::time::timeout(TIMEOUT, resolve_follow_target(&base))
        .await
        .map_err(|_| ApiError::ServiceUnavailable {
            error_message: "Server actor lookup timed out".into(),
        })??;
    if input.actor_id.as_ref().is_some_and(|expected| *expected != actor) {
        return Err(ApiError::Conflict {
            error_message: "The instance actor changed. Search again before following.".into(),
        });
    }
    let activity = data
        .local
        .id
        .join(&format!(
            "/federation/activities/follow/{}",
            uuid::Uuid::new_v4()
        ))
        .map_err(|_| internal_error())?;
    let pool = data.pool.clone();
    let local = data.local.actor_id;
    let saved = web::block(move || -> crate::db::error::DbResult<_> {
        let mut conn = pool.get()?;
        conn.transaction(|conn| {
            following::actions::lock(conn, local)?;
            let restriction = following::actions::read::restriction(conn, local, &server.domain)?;
            if restriction.blocked || restriction.undo_pending {
                return Ok(None);
            }
            following::insert::enqueue(
                conn, local, &server.domain, &server.name,
                actor.as_str(), inbox.as_str(), activity.as_str(),
            ).map(Some)
        })
    })
    .await
    .map_err(|_| internal_error())??;
    let saved = saved.ok_or_else(|| ApiError::Conflict {
        error_message: "This instance is blocked or an Unfollow is still being delivered.".into(),
    })?;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", FollowingEntry::from(saved))))
}

#[get("/federation/following")]
pub async fn list_following(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    query: web::Query<FollowingQuery>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    if query.offset < 0 {
        return Err(ApiError::BadRequest {
            error_message: "Offset must not be negative".into(),
        });
    }
    let pool = pool.get_ref().clone();
    let offset = query.offset;
    let confirmed = query.confirmed;
    let page = web::block(move || {
        let mut conn = pool.get()?;
        following::read::list(&mut conn, offset, confirmed)
    })
    .await
    .map_err(|_| internal_error())??;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", FollowingResponse {
            following: page.following.into_iter().map(FollowingEntry::from).collect(),
            offset: page.offset,
            next_offset: page.next_offset,
        })))
}

fn internal_error() -> ApiError {
    ApiError::InternalServerError {
        error_message: "Following lookup or update failed".into(),
    }
}

#[derive(Serialize)]
struct RelationshipPage {
    instances: Vec<following::relationships::Relationship>,
    offset: i64,
    next_offset: Option<i64>,
}

#[get("/federation/instance-follows")]
pub async fn list_relationships(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    query: web::Query<FollowingQuery>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    let offset = query.offset;
    if offset < 0 {
        return Err(ApiError::BadRequest { error_message: "Offset must not be negative".into() });
    }
    let pool = pool.get_ref().clone();
    let page = web::block(move || -> crate::db::error::DbResult<_> {
        use following::relationships::{list, LIMIT};
        let mut conn = pool.get()?;
        let mut instances = list(&mut conn, offset)?;
        let next_offset = (instances.len() > LIMIT as usize).then(|| offset.saturating_add(LIMIT));
        instances.truncate(LIMIT as usize);
        Ok(RelationshipPage { instances, offset, next_offset })
    }).await.map_err(|_| internal_error())??;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", page)))
}

#[get("/federation/instance-follows/counts")]
pub async fn request_counts(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    let pool = pool.get_ref().clone();
    let counts = web::block(move || -> crate::db::error::DbResult<_> {
        let mut conn = pool.get()?;
        following::relationships::counts(&mut conn)
    }).await.map_err(|_| internal_error())??;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", counts)))
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum RelationshipAction { Unfollow, Block, Unblock }

#[derive(Deserialize)]
pub struct UpdateRelationship {
    domain: String,
    action: RelationshipAction,
}

#[post("/federation/instance-follows/actions")]
pub async fn update_relationship(
    session: web::ReqData<Session>,
    config: web::Data<Option<FederationConfig<FederationContext>>>,
    input: web::Json<UpdateRelationship>,
) -> Result<HttpResponse, ApiError> {
    use following::actions::{self, delete, insert};
    require_admin(&session)?;
    let config = config.get_ref().as_ref().ok_or_else(|| ApiError::ServiceUnavailable {
        error_message: "Federation is disabled".into(),
    })?;
    let data = config.to_request_data();
    let domain = domain_url(&input.domain).and_then(|url| url.domain().map(str::to_owned))
        .ok_or_else(|| ApiError::BadRequest { error_message: "Enter an instance domain.".into() })?;
    if data.local.id.domain() == Some(domain.as_str()) {
        return Err(ApiError::BadRequest { error_message: "Choose a remote instance.".into() });
    }
    let undo = data.local.id.join(&format!("/federation/activities/undo/{}", uuid::Uuid::new_v4()))
        .map_err(|_| internal_error())?;
    let pool = data.pool.clone();
    let local = data.local.clone();
    let action = input.action;
    web::block(move || -> crate::db::error::DbResult<()> {
        let mut conn = pool.get()?;
        conn.transaction(|conn| {
            actions::lock(conn, local.actor_id)?;
            if matches!(action, RelationshipAction::Unblock) {
                return delete::unblock(conn, local.actor_id, &domain);
            }
            let block = matches!(action, RelationshipAction::Block);
            let outgoing = delete::outgoing(conn, local.actor_id, &domain, block)?;
            if let Some(item) = outgoing.as_ref() {
                let sent_or_in_flight = item.status == "accepted" || item.attempts > 0;
                let local_activity = url::Url::parse(&item.activity_id)
                    .is_ok_and(|id| id.origin() == local.id.origin());
                if sent_or_in_flight && local_activity {
                    insert::enqueue_undo(conn, item, undo.as_str())?;
                }
            }
            if block {
                let name = outgoing.as_ref().map(|item| item.name.as_str()).unwrap_or(&domain);
                insert::block(conn, local.actor_id, &domain, name)?;
                crate::db::federation::inbox::follow::delete::by_instance_domain(conn, local.actor_id, &domain)?;
            }
            Ok(())
        })
    }).await.map_err(|_| internal_error())??;
    Ok(HttpResponse::Ok().json(Body::new("ok", true)))
}
