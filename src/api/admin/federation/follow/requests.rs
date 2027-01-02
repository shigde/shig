use crate::models::federation::{context::FederationContext, inbox::follow::FollowDecision};
use crate::{
    api::admin::require_admin,
    db::{federation::inbox::follow::read::list_pending, DbPool},
    models::{auth::session::Session, error::ApiError, http::response::Body},
};
use activitypub_federation::config::FederationConfig;
use actix_web::{get, post, web, HttpResponse};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct RequestQuery {
    #[serde(default)]
    offset: i64,
}

#[get("/federation/followers")]
pub async fn followers(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    query: web::Query<RequestQuery>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    if query.offset < 0 {
        return Err(ApiError::BadRequest {
            error_message: "Offset must not be negative".into(),
        });
    }
    let pool = pool.get_ref().clone();
    let offset = query.offset;
    let page = web::block(move || {
        let mut conn = pool.get()?;
        crate::db::federation::inbox::follow::read::list_followers(&mut conn, offset)
    })
    .await
    .map_err(|_| ApiError::InternalServerError {
        error_message: "Follower lookup failed".into(),
    })??;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", page)))
}

#[get("/federation/follow-requests/{id}")]
pub async fn get_request(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    id: web::Path<i64>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    if *id <= 0 {
        return Err(ApiError::BadRequest {
            error_message: "Invalid Follow request ID".into(),
        });
    }
    let pool = pool.get_ref().clone();
    let id = id.into_inner();
    let request = web::block(move || {
        let mut conn = pool.get()?;
        crate::db::federation::inbox::follow::read::find(&mut conn, id)
    })
    .await
    .map_err(|_| ApiError::InternalServerError {
        error_message: "Follow request lookup failed".into(),
    })??
    .ok_or_else(|| ApiError::NotFound {
        error_message: "Follow request not found".into(),
    })?;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", request)))
}

#[post("/federation/follow-requests/{id}/accept")]
pub async fn accept(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    config: web::Data<Option<FederationConfig<FederationContext>>>,
    id: web::Path<i64>,
) -> Result<HttpResponse, ApiError> {
    decide(session, pool, config, id, FollowDecision::Accept).await
}

#[post("/federation/follow-requests/{id}/reject")]
pub async fn reject(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    config: web::Data<Option<FederationConfig<FederationContext>>>,
    id: web::Path<i64>,
) -> Result<HttpResponse, ApiError> {
    decide(session, pool, config, id, FollowDecision::Reject).await
}

async fn decide(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    config: web::Data<Option<FederationConfig<FederationContext>>>,
    id: web::Path<i64>,
    decision: FollowDecision,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    if *id <= 0 {
        return Err(ApiError::BadRequest {
            error_message: "Invalid Follow request ID".into(),
        });
    }
    let local = config
        .get_ref()
        .as_ref()
        .ok_or_else(|| ApiError::ServiceUnavailable {
            error_message: "Federation is disabled".into(),
        })?
        .to_request_data()
        .local
        .clone();
    let pool = pool.get_ref().clone();
    let id = id.into_inner();
    let administrator = session.principal.id;
    let request = web::block(move || {
        use crate::db::federation::inbox::follow::{
            read,
            update::{self, DecisionOutcome},
        };
        let mut conn = pool.get().map_err(ApiError::from)?;
        match update::decide(&mut conn, id, administrator, decision, &local)? {
            DecisionOutcome::NotFound => {
                return Err(ApiError::NotFound {
                    error_message: "Follow request not found".into(),
                })
            }
            DecisionOutcome::Conflict => {
                return Err(ApiError::Conflict {
                    error_message: "Follow request already has a different decision".into(),
                })
            }
            DecisionOutcome::Forbidden => {
                return Err(ApiError::Forbidden {
                    error_message: "Administrator access required".into(),
                })
            }
            DecisionOutcome::Updated => log::info!(
                "Follow request decided, request_id={}, administrator_id={}, status={:?}",
                id,
                administrator,
                decision.status()
            ),
            DecisionOutcome::Unchanged => {}
        }
        read::find(&mut conn, id)?.ok_or_else(|| ApiError::NotFound {
            error_message: "Follow request not found".into(),
        })
    })
    .await
    .map_err(|_| ApiError::InternalServerError {
        error_message: "Follow decision failed".into(),
    })??;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", request)))
}

#[get("/federation/follow-requests")]
pub async fn list(
    session: web::ReqData<Session>,
    pool: web::Data<DbPool>,
    query: web::Query<RequestQuery>,
) -> Result<HttpResponse, ApiError> {
    require_admin(&session)?;
    if query.offset < 0 {
        return Err(ApiError::BadRequest {
            error_message: "Offset must not be negative".into(),
        });
    }
    let pool = pool.get_ref().clone();
    let offset = query.offset;
    let page = web::block(move || {
        let mut conn = pool.get()?;
        list_pending(&mut conn, offset)
    })
    .await
    .map_err(|_| ApiError::InternalServerError {
        error_message: "Follow request lookup failed".into(),
    })??;
    Ok(HttpResponse::Ok()
        .insert_header(("Cache-Control", "no-store"))
        .json(Body::new("ok", page)))
}

#[cfg(test)]
mod tests;
