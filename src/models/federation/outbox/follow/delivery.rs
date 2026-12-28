use super::responses::DeliveryStatus;
use crate::{
    db::federation::outbox::follow::{
        claim::{self, ClaimedResponse},
        update,
    },
    models::federation::{
        activities::follow_response::FollowResponse, actors::SigningActor,
        context::FederationContext,
    },
};
use activitypub_federation::{
    activity_sending::SendActivityTask, config::FederationConfig, protocol::context::WithContext,
    traits::ActivityHandler,
};
use reqwest_middleware::{Middleware, Next};
use std::{
    sync::{
        atomic::{AtomicU16, Ordering},
        Arc,
    },
    time::Duration,
};

type Config = FederationConfig<FederationContext>;

/// Observe HTTP results because the library treats terminal 4xx responses as handled.
/// Shig must still distinguish those responses from successful delivery.
struct ObserveStatus(Arc<AtomicU16>);

#[async_trait::async_trait]
impl Middleware for ObserveStatus {
    async fn handle(
        &self,
        request: reqwest::Request,
        extensions: &mut http::Extensions,
        next: Next<'_>,
    ) -> reqwest_middleware::Result<reqwest::Response> {
        let response = next.run(request, extensions).await?;
        self.0.store(response.status().as_u16(), Ordering::Relaxed);
        Ok(response)
    }
}

pub struct DeliveryWorker(tokio::task::JoinHandle<()>);

impl Drop for DeliveryWorker {
    fn drop(&mut self) {
        self.0.abort();
    }
}

impl DeliveryWorker {
    pub async fn start(config: &Config) -> anyhow::Result<Self> {
        let data = config.to_request_data();
        let observed = Arc::new(AtomicU16::new(0));
        let client = reqwest_middleware::ClientBuilder::new(
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .user_agent(concat!("Shig/", env!("CARGO_PKG_VERSION")))
                .build()?,
        )
        .with(ObserveStatus(observed.clone()))
        .build();
        // Use the library's production URL validation. Never enable debug in this worker.
        let sender = FederationConfig::builder()
            .domain(data.domain())
            .app_data(data.app_data().clone())
            .client(client)
            .build()
            .await?;
        Ok(Self(tokio::spawn(async move {
            loop {
                match process_one(&sender, &observed).await {
                    Ok(true) => continue,
                    Ok(false) => {}
                    Err(_) => {
                        log::debug!("Follow response worker could not access its database queue")
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        })))
    }
}

pub(crate) async fn process_one(
    config: &Config,
    observed: &Arc<AtomicU16>,
) -> anyhow::Result<bool> {
    let data = config.to_request_data();
    let pool = data.pool.clone();
    let local_id = data.local.actor_id;
    let response = actix_web::web::block(move || {
        let mut conn = pool.get()?;
        claim::next(&mut conn, local_id)
    })
    .await??;
    let Some(response) = response else {
        return Ok(false);
    };
    let (status, http_status) =
        tokio::time::timeout(Duration::from_secs(60), send(config, &response, observed))
            .await
            .unwrap_or((DeliveryStatus::Pending, None));
    let pool = data.pool.clone();
    actix_web::web::block(move || {
        let mut conn = pool.get()?;
        let changed = update::finish(&mut conn, &response, status, http_status)?;
        if changed {
            match status {
                DeliveryStatus::Delivered => log::info!(
                    "Follow response delivered, request_id={}",
                    response.request_id
                ),
                DeliveryStatus::Failed => log::warn!(
                    "Follow response delivery failed, request_id={}, http_status={:?}",
                    response.request_id,
                    http_status
                ),
                _ => log::debug!(
                    "Follow response will be retried, request_id={}, attempt={}, http_status={:?}",
                    response.request_id,
                    response.attempts,
                    http_status
                ),
            }
        }
        Ok::<_, crate::db::error::DbError>(())
    })
    .await??;
    Ok(true)
}

fn outcome(success: bool, code: Option<u16>) -> DeliveryStatus {
    match code {
        Some(200..=299) if success => DeliveryStatus::Delivered,
        Some(code @ 400..=499) if code != 408 && code != 429 => DeliveryStatus::Failed,
        _ => DeliveryStatus::Pending,
    }
}

async fn send(
    config: &Config,
    response: &ClaimedResponse,
    observed: &Arc<AtomicU16>,
) -> (DeliveryStatus, Option<u16>) {
    let data = config.to_request_data();
    let activity: WithContext<FollowResponse> = match serde_json::from_str(&response.payload) {
        Ok(activity) => activity,
        Err(_) => return (DeliveryStatus::Failed, None),
    };
    if activity.verify(&data).await.is_err() {
        return (DeliveryStatus::Failed, None);
    }
    let inbox: url::Url = match response.inbox.parse() {
        Ok(url) => url,
        Err(_) => return (DeliveryStatus::Failed, None),
    };
    // The library requires a DNS domain for its Host header; never panic on IP inboxes.
    if inbox.domain().is_none()
        || !inbox.username().is_empty()
        || inbox.password().is_some()
        || inbox.fragment().is_some()
    {
        return (DeliveryStatus::Failed, None);
    }
    let pool = data.pool.clone();
    let local = data.local.clone();
    let signer = match actix_web::web::block(move || {
        let mut conn = pool.get()?;
        SigningActor::load(&mut conn, &local)
    })
    .await
    {
        Ok(Ok(signer)) => signer,
        _ => return (DeliveryStatus::Pending, None),
    };
    let tasks = match SendActivityTask::prepare(&activity, &signer, vec![inbox], &data).await {
        Ok(tasks) if tasks.len() == 1 => tasks,
        _ => return (DeliveryStatus::Pending, None),
    };
    observed.store(0, Ordering::Relaxed);
    let success = tasks[0].sign_and_send(&data).await.is_ok();
    let code = match observed.load(Ordering::Relaxed) {
        0 => None,
        code => Some(code),
    };
    (outcome(success, code), code)
}

#[cfg(test)]
pub(crate) mod tests;
