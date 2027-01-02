use crate::{
    models::federation::{activities::follow::Follow, context::FederationContext, actors::RemoteActor},
    models::error::ApiError,
};
use activitypub_federation::{
    actix_web::inbox::receive_activity, config::FederationConfig, protocol::context::WithContext,
};
use actix_web::{web, HttpRequest, HttpResponse};
use crate::models::federation::activities::follow_decision::IncomingFollowDecision;

type Config = web::Data<Option<FederationConfig<FederationContext>>>;
const MAX_ACTIVITY_BYTES: usize = 100 * 1024;

async fn receive(
    config: Config,
    request: HttpRequest,
    body: web::Bytes,
) -> Result<HttpResponse, ApiError> {
    let config = config
        .get_ref()
        .as_ref()
        .ok_or_else(|| ApiError::NotFound {
            error_message: "Federation is disabled".into(),
        })?;
    // Both branches use the existing signed inbox verification.
    let envelope: serde_json::Value = serde_json::from_slice(&body).map_err(|_| ApiError::BadRequest {
        error_message: "Invalid federation activity".into(),
    })?;
    let data = config.to_request_data();
    match envelope.get("type").and_then(serde_json::Value::as_str) {
        Some("Undo") => {
            use crate::models::federation::activities::undo_follow::UndoFollow;
            receive_activity::<WithContext<UndoFollow>, RemoteActor, FederationContext>(
                request, body, &data,
            ).await
        }
        Some("Accept" | "Reject") => {
            receive_activity::<WithContext<IncomingFollowDecision>, RemoteActor, FederationContext>(
                request, body, &data,
            ).await
        }
        _ => receive_activity::<WithContext<Follow>, RemoteActor, FederationContext>(
            request, body, &data,
        ).await,
    }
}

async fn receive_named(
    config: Config,
    name: web::Path<String>,
    request: HttpRequest,
    body: web::Bytes,
) -> Result<HttpResponse, ApiError> {
    let local = config
        .get_ref()
        .as_ref()
        .ok_or_else(|| ApiError::NotFound {
            error_message: "Federation is disabled".into(),
        })?;
    if name.as_str() != local.local.preferred_username {
        return Err(ApiError::NotFound {
            error_message: "Unknown federation actor".into(),
        });
    }
    receive(config, request, body).await
}

pub fn configure(cfg: &mut web::ServiceConfig) {
    cfg.service(
        web::resource("/federation/inbox")
            .app_data(web::PayloadConfig::new(MAX_ACTIVITY_BYTES))
            .route(web::post().to(receive)),
    )
    .service(
        web::resource("/federation/accounts/{name}/inbox")
            .app_data(web::PayloadConfig::new(MAX_ACTIVITY_BYTES))
            .route(web::post().to(receive_named)),
    );
}

#[cfg(test)]
mod tests;
