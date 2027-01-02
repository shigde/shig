use super::*;
use crate::models::federation::{context::unused_test_pool, actors::LocalActor};
use actix_web::{http::StatusCode, test, App};
use serde_json::json;

async fn config() -> FederationConfig<FederationContext> {
    // Reuse the same local Actor/Instance records as the discovery tests.
    let now = chrono::Utc::now().naive_utc();
    let iris = crate::util::iri::IriSet::new("shig", "example.org", true);
    let local = LocalActor::from_records(
        crate::db::instances::Instance {
            id: 1,
            actor_id: 7,
            is_home: true,
            domain: "example.org".into(),
            tls: true,
            token: None,
            created_at: now,
            updated_at: now,
        },
        crate::db::actors::Actor {
            id: 7,
            preferred_username: "shig".into(),
            actor_type: "Application".into(),
            actor_iri: iris.actor,
            public_key: Some("PUBLIC-KEY".into()),
            private_key: Some("PRIVATE-KEY".into()),
            following_iri: Some(iris.following),
            followers_iri: Some(iris.followers),
            inbox_iri: Some(iris.inbox),
            outbox_iri: Some(iris.outbox),
            shared_inbox_iri: Some(iris.shared_inbox),
            instance_id: None,
            remote_created_at: None,
            created_at: now,
            updated_at: now,
        },
    )
    .unwrap();
    local
        .into_federation_config(unused_test_pool())
        .await
        .unwrap()
}

#[actix_web::test]
async fn rejects_unsigned_requests_before_database_access() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(config().await)))
            .configure(crate::api::config_services),
    )
    .await;
    for path in ["/federation/inbox", "/federation/accounts/shig/inbox"] {
        let response = test::call_service(&app, test::TestRequest::post().uri(path)
            .set_json(json!({"type":"Follow", "id":"https://remote.example/follow/1", "actor":"https://remote.example/actor", "object":"https://example.org/federation/accounts/shig"})).to_request()).await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        for kind in ["Accept", "Reject"] {
            let response = test::call_service(&app, test::TestRequest::post().uri(path)
                .set_json(json!({"type":kind, "id":"https://remote.example/decision/1",
                    "actor":"https://remote.example/actor",
                    "object":"https://example.org/federation/activities/follow/1"})).to_request()).await;
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
    }
}

#[actix_web::test]
async fn disabled_or_unknown_inboxes_return_not_found() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(None::<FederationConfig<FederationContext>>))
            .configure(configure),
    )
    .await;
    for path in ["/federation/inbox", "/federation/accounts/shig/inbox"] {
        let response = test::call_service(
            &app,
            test::TestRequest::post()
                .uri(path)
                .set_payload("{}")
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(config().await)))
            .configure(configure),
    )
    .await;
    let response = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/federation/accounts/unknown/inbox")
            .set_payload("{}")
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn rejects_oversized_activities() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(config().await)))
            .configure(configure),
    )
    .await;
    let response = test::call_service(
        &app,
        test::TestRequest::post()
            .uri("/federation/inbox")
            .set_payload(vec![b'x'; MAX_ACTIVITY_BYTES + 1])
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

mod integration;

#[actix_web::test]
async fn remote_actor_type_lists_are_classified_before_persistence() {
    use crate::models::federation::actors::{ActorKind, RemoteActorDocument};
    use activitypub_federation::traits::Object;
    let config = config().await;
    let data = config.to_request_data();
    let mut document = json!({
        "id":"https://remote.example/actor",
        "type":["https://remote.example/CustomActor", "Person", "Person"],
        "preferredUsername":"remote", "inbox":"https://remote.example/inbox",
        "publicKey":{"id":"https://remote.example/actor#main-key","owner":"https://remote.example/actor","publicKeyPem":"PUBLIC-KEY"}
    });
    let actor: RemoteActorDocument = serde_json::from_value(document.clone()).unwrap();
    assert!(matches!(actor.kind, ActorKind::Person(_)));
    RemoteActor::verify(&actor, actor.id.inner(), &data).await.unwrap();

    document["type"] = json!(["Person", "Application"]);
    assert!(serde_json::from_value::<RemoteActorDocument>(document.clone()).is_err());

    document["type"] = json!(["https://remote.example/CustomActor"]);
    let actor: RemoteActorDocument = serde_json::from_value(document).unwrap();
    assert!(matches!(actor.kind, ActorKind::Unknown(_)));
    assert!(matches!(RemoteActor::verify(&actor, actor.id.inner(), &data).await,
        Err(crate::models::error::ApiError::BadRequest { .. })));
    // The test pool is deliberately unreachable: reject before any database access.
    assert!(matches!(RemoteActor::from_json(actor, &data).await,
        Err(crate::models::error::ApiError::BadRequest { .. })));
}

#[actix_web::test]
async fn remote_actor_verification_rejects_local_ids_and_foreign_key_owners() {
    use crate::models::federation::actors::RemoteActorDocument;
    use activitypub_federation::traits::Object;
    let config = config().await;
    let mut actor: RemoteActorDocument = serde_json::from_value(json!({
        "id":"https://remote.example/actor", "type":"Application", "preferredUsername":"remote",
        "inbox":"https://remote.example/inbox",
        "publicKey":{"id":"https://remote.example/actor#main-key","owner":"https://remote.example/actor","publicKeyPem":"PUBLIC-KEY"}
    })).unwrap();
    let remote = url::Url::parse("https://remote.example/actor").unwrap();
    RemoteActor::verify(&actor, &remote, &config.to_request_data())
        .await
        .unwrap();
    actor.public_key.owner = url::Url::parse("https://someone.example/actor").unwrap();
    assert!(
        RemoteActor::verify(&actor, &remote, &config.to_request_data())
            .await
            .is_err()
    );
    actor.id = config.local.id.clone().into();
    actor.public_key.owner = config.local.id.clone();
    assert!(
        RemoteActor::verify(&actor, &config.local.id, &config.to_request_data())
            .await
            .is_err()
    );
}
