use super::*;
use crate::models::federation::{
    activities::{follow::Follow, follow_response::FollowResponse},
    actors::{LocalActor, SigningActor},
    context::unused_test_pool,
    inbox::follow::FollowDecision,
};
use activitypub_federation::{config::Data, traits::ActivityHandler};
use serde::Deserialize;
use serde_json::json;
use std::sync::Mutex;

/// No sockets: intercept the library's fully signed HTTP request before transport.
pub(crate) struct Capture {
    pub sent: Arc<Mutex<Vec<reqwest::Request>>>,
    pub status: Arc<AtomicU16>,
}

pub(crate) async fn sender_config(
    context: FederationContext,
    sent: Arc<Mutex<Vec<reqwest::Request>>>,
    status: Arc<AtomicU16>,
) -> (Config, Arc<AtomicU16>) {
    let observed = Arc::new(AtomicU16::new(0));
    let client = reqwest_middleware::ClientBuilder::new(reqwest::Client::new())
        .with(ObserveStatus(observed.clone()))
        .with(Capture { sent, status })
        .build();
    let config = FederationConfig::builder()
        .domain(context.local.domain.clone())
        .app_data(context)
        .client(client)
        .debug(true)
        .build()
        .await
        .unwrap();
    (config, observed)
}

#[async_trait::async_trait]
impl Middleware for Capture {
    async fn handle(
        &self,
        request: reqwest::Request,
        _: &mut http::Extensions,
        _: Next<'_>,
    ) -> reqwest_middleware::Result<reqwest::Response> {
        self.sent.lock().unwrap().push(request);
        Ok(http::Response::builder()
            .status(self.status.load(Ordering::Relaxed))
            .body(Vec::<u8>::new())
            .unwrap()
            .into())
    }
}

/// Receive only in the test: production inboxes do not accept these response types.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
struct Received(FollowResponse);

#[async_trait::async_trait]
impl ActivityHandler for Received {
    type DataType = FederationContext;
    type Error = anyhow::Error;
    fn id(&self) -> &url::Url {
        &self.0.id
    }
    fn actor(&self) -> &url::Url {
        &self.0.actor
    }
    async fn verify(&self, data: &Data<FederationContext>) -> anyhow::Result<()> {
        self.0.verify(data).await?;
        Ok(())
    }
    async fn receive(self, _: &Data<FederationContext>) -> anyhow::Result<()> {
        Ok(())
    }
}

#[test]
fn follow_delivery_distinguishes_success_terminal_errors_and_retryable_errors() {
    for code in [200, 201, 202, 204, 299] {
        assert_eq!(outcome(true, Some(code)), DeliveryStatus::Delivered);
    }
    for code in [400, 401, 403, 404, 410, 422] {
        assert_eq!(outcome(true, Some(code)), DeliveryStatus::Failed);
    }
    for code in [None, Some(301), Some(408), Some(429), Some(500), Some(503)] {
        assert_eq!(outcome(false, code), DeliveryStatus::Pending);
    }
    assert_eq!(outcome(false, Some(200)), DeliveryStatus::Pending);
    // The library returns Ok for permanent 4xx; the observer must still classify failure.
    assert_eq!(outcome(true, Some(403)), DeliveryStatus::Failed);
}

#[actix_web::test]
async fn accept_and_reject_are_signed_by_the_existing_instance_key_and_verify_in_the_library() {
    let (local, record) = SigningActor::test_fixture();
    let signer = SigningActor::from_record(local.clone(), record).unwrap();
    let sent = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::new(AtomicU16::new(0));
    let remote_status = Arc::new(AtomicU16::new(202));
    let client = reqwest_middleware::ClientBuilder::new(reqwest::Client::new())
        .with(ObserveStatus(observed.clone()))
        .with(Capture {
            sent: sent.clone(),
            status: remote_status.clone(),
        })
        .build();
    let context = FederationContext {
        local: local.clone(),
        pool: unused_test_pool(),
    };
    let config = FederationConfig::builder()
        .domain("example.org")
        .app_data(context.clone())
        .client(client)
        .debug(true)
        .build()
        .await
        .unwrap();
    let receiver = FederationConfig::builder()
        .domain("remote.example")
        .app_data(context)
        .debug(true)
        .build()
        .await
        .unwrap();
    for (decision, expected) in [
        (FollowDecision::Accept, "Accept"),
        (FollowDecision::Reject, "Reject"),
    ] {
        remote_status.store(202, Ordering::Relaxed);
        let follow = Follow {
            id: "https://remote.example/follow/1".parse().unwrap(),
            actor: "https://remote.example/actor".parse().unwrap(),
            object: local.id.clone(),
            _kind: Default::default(),
        };
        let activity = WithContext::new_default(FollowResponse::new(
            local
                .id
                .join(&format!("/federation/activities/{expected}"))
                .unwrap(),
            local.id.clone(),
            decision,
            follow,
        ));
        activity.verify(&config.to_request_data()).await.unwrap();
        let tasks = SendActivityTask::prepare(
            &activity,
            &signer,
            vec!["https://remote.example/inbox".parse().unwrap()],
            &config.to_request_data(),
        )
        .await
        .unwrap();
        assert_eq!(tasks.len(), 1);
        tasks[0]
            .sign_and_send(&config.to_request_data())
            .await
            .unwrap();
        assert_eq!(observed.load(Ordering::Relaxed), 202);
        let request = sent.lock().unwrap().pop().unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert!(request.headers()["signature"]
            .to_str()
            .unwrap()
            .contains(&format!("{}#main-key", local.id)));
        let body = request.body().unwrap().as_bytes().unwrap();
        let value: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(value["type"], expected);
        assert_eq!(value["actor"], local.id.as_str());
        assert_eq!(value["object"]["type"], "Follow");
        assert_eq!(value["object"]["id"], "https://remote.example/follow/1");
        assert_eq!(value["object"]["actor"], "https://remote.example/actor");
        assert_eq!(value["object"]["object"], local.id.as_str());
        assert_eq!(value["to"], json!(["https://remote.example/actor"]));
        assert!(!String::from_utf8_lossy(body).contains("PRIVATE KEY"));
        let incoming = |path: &str| {
            let mut incoming = actix_web::test::TestRequest::post().uri(path);
            for (name, value) in request.headers() {
                incoming = incoming.insert_header((name.as_str(), value.to_str().unwrap()));
            }
            incoming.to_http_request()
        };
        let data = receiver.to_request_data();
        activitypub_federation::actix_web::inbox::receive_activity::<
            WithContext<Received>,
            LocalActor,
            FederationContext,
        >(
            incoming("/inbox"),
            bytes::Bytes::copy_from_slice(body),
            &data,
        )
        .await
        .unwrap();
        assert!(
            activitypub_federation::actix_web::inbox::receive_activity::<
                WithContext<Received>,
                LocalActor,
                FederationContext,
            >(
                incoming("/wrong-path"),
                bytes::Bytes::copy_from_slice(body),
                &data
            )
            .await
            .is_err()
        );
        assert!(
            activitypub_federation::actix_web::inbox::receive_activity::<
                WithContext<Received>,
                LocalActor,
                FederationContext,
            >(
                incoming("/inbox"),
                bytes::Bytes::from_static(b"tampered"),
                &data
            )
            .await
            .is_err()
        );
        for (code, expected) in [
            (403, DeliveryStatus::Failed),
            (408, DeliveryStatus::Pending),
            (429, DeliveryStatus::Pending),
            (503, DeliveryStatus::Pending),
        ] {
            remote_status.store(code, Ordering::Relaxed);
            observed.store(0, Ordering::Relaxed);
            let success = tasks[0]
                .sign_and_send(&config.to_request_data())
                .await
                .is_ok();
            assert_eq!(observed.load(Ordering::Relaxed), code);
            assert_eq!(outcome(success, Some(code)), expected);
        }
    }
}
