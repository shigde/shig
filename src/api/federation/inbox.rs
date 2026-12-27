use crate::{
    models::federation::{activities::follow::Follow, context::FederationContext, actors::RemoteActor},
    models::error::ApiError,
};
use activitypub_federation::{
    actix_web::inbox::receive_activity, config::FederationConfig, protocol::context::WithContext,
};
use actix_web::{web, HttpRequest, HttpResponse};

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
    receive_activity::<WithContext<Follow>, RemoteActor, FederationContext>(
        request,
        body,
        &config.to_request_data(),
    )
    .await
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
