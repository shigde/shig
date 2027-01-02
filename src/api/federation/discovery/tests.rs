use super::*;
use crate::{
    db::{actors::Actor, instances::Instance},
    models::federation::{context::unused_test_pool, actors::LocalActor},
    util::iri::IriSet,
};
use activitypub_federation::traits::Actor as _;
use actix_web::{http::StatusCode, test, App};
use serde_json::Value;

fn identity() -> LocalActor {
    let now = chrono::Utc::now().naive_utc();
    let iris = IriSet::new("shig", "example.org", true);
    LocalActor::from_records(
        Instance {
            id: 1,
            actor_id: 7,
            is_home: true,
            domain: "example.org".into(),
            tls: true,
            token: Some("DO-NOT-EXPOSE-TOKEN".into()),
            created_at: now,
            updated_at: now,
        },
        Actor {
            id: 7,
            preferred_username: "shig".into(),
            actor_type: "Application".into(),
            actor_iri: iris.actor,
            public_key: Some("PUBLIC-KEY".into()),
            private_key: Some("DO-NOT-EXPOSE-PRIVATE-KEY".into()),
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
    .unwrap()
}

#[actix_web::test]
async fn library_object_adapter_reads_only_the_existing_local_identity() {
    let instance = identity();
    let state = instance
        .clone()
        .into_federation_config(unused_test_pool())
        .await
        .unwrap();
    let data = state.to_request_data();
    let loaded = LocalActor::read_from_id(instance.id.clone(), &data)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(loaded.id(), instance.id);
    assert_eq!(loaded.inbox(), instance.inbox);
    assert_eq!(loaded.private_key_pem(), None);
    assert!(LocalActor::read_from_id(
        Url::parse("https://remote.example/actor").unwrap(),
        &data
    )
    .await
    .unwrap()
    .is_none());

    let document = loaded.clone().into_json(&data).await.unwrap();
    assert!(document.manually_approves_followers);
    LocalActor::verify(&document, &instance.id, &data)
        .await
        .unwrap();
    assert!(LocalActor::verify(
        &document,
        &Url::parse("https://remote.example/").unwrap(),
        &data
    )
    .await
    .is_err());
    assert!(LocalActor::from_json(document, &data).await.is_err());
    assert!(loaded.delete(&data).await.is_err());
}

#[actix_web::test]
async fn publishes_existing_instance_identity_without_secrets_or_login() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(
                identity()
                    .into_federation_config(unused_test_pool())
                    .await
                    .unwrap(),
            )))
            .configure(crate::api::config_services),
    )
    .await;
    let response = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/federation/accounts/shig")
            .insert_header(("Accept", FEDERATION_CONTENT_TYPE))
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        FEDERATION_CONTENT_TYPE
    );
    let value: Value = test::read_body_json(response).await;
    assert_eq!(value["id"], "https://example.org/federation/accounts/shig");
    assert_eq!(value["type"], "Application");
    assert_eq!(
        value["inbox"],
        "https://example.org/federation/accounts/shig/inbox"
    );
    assert_eq!(
        value["endpoints"]["sharedInbox"],
        "https://example.org/federation/inbox"
    );
    assert_eq!(value["publicKey"]["owner"], value["id"]);
    assert_eq!(
        value["publicKey"]["id"],
        "https://example.org/federation/accounts/shig#main-key"
    );
    assert_eq!(value["publicKey"]["publicKeyPem"], "PUBLIC-KEY");
    assert!(!value.to_string().contains("DO-NOT-EXPOSE"));
    assert!(value.get("privateKey").is_none());
}

#[actix_web::test]
async fn webfinger_resolves_only_the_local_instance_and_uses_canonical_urls() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(
                identity()
                    .into_federation_config(unused_test_pool())
                    .await
                    .unwrap(),
            )))
            .configure(configure),
    )
    .await;
    for resource in [
        "acct:shig@example.org",
        "https://example.org/federation/accounts/shig",
    ] {
        let response = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/.well-known/webfinger?resource={resource}"))
                .insert_header(("Host", "untrusted.example"))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get("content-type").unwrap(),
            "application/jrd+json"
        );
        let body: Value = test::read_body_json(response).await;
        assert_eq!(body["subject"], "acct:shig@example.org");
        assert_eq!(
            body["links"][0]["href"],
            "https://example.org/federation/accounts/shig"
        );
    }
    for resource in [
        "acct:alice@example.org",
        "acct:shig@remote.example",
        "https://remote.example/actor",
    ] {
        let response = test::call_service(
            &app,
            test::TestRequest::get()
                .uri(&format!("/.well-known/webfinger?resource={resource}"))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
    let response = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/.well-known/webfinger")
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[actix_web::test]
async fn webfinger_filters_relations_and_rejects_duplicate_resources() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(
                identity()
                    .into_federation_config(unused_test_pool())
                    .await
                    .unwrap(),
            )))
            .configure(configure),
    )
    .await;
    for (relations, count) in [("rel=self", 1), ("rel=other", 0), ("rel=other&rel=self", 1)] {
        let body: Value = test::call_and_read_body_json(
            &app,
            test::TestRequest::get()
                .uri(&format!(
                    "/.well-known/webfinger?resource=acct:shig@example.org&{relations}"
                ))
                .to_request(),
        )
        .await;
        assert_eq!(body["links"].as_array().unwrap().len(), count);
    }
    let response = test::call_service(&app, test::TestRequest::get()
        .uri("/.well-known/webfinger?resource=acct:shig@example.org&resource=acct:other@example.org")
        .to_request()).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}

#[actix_web::test]
async fn nodeinfo_links_to_versioned_metadata_without_invented_user_counts() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(
                identity()
                    .into_federation_config(unused_test_pool())
                    .await
                    .unwrap(),
            )))
            .configure(configure),
    )
    .await;
    let links: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri("/.well-known/nodeinfo")
            .to_request(),
    )
    .await;
    assert_eq!(
        links["links"][0]["href"],
        "https://example.org/nodeinfo/2.0"
    );
    assert_eq!(links["links"][1]["rel"], crate::api::admin::federation::search::APPLICATION_REL);
    assert_eq!(links["links"][1]["href"], "https://example.org/federation/accounts/shig");
    let info: Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get().uri("/nodeinfo/2.0").to_request(),
    )
    .await;
    assert_eq!(info["version"], "2.0");
    assert_eq!(info["software"]["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(info["protocols"], json!(["activitypub"]));
    assert_eq!(info["usage"]["users"], json!({}));
}

#[actix_web::test]
async fn private_outbox_and_following_remain_empty_while_inbox_requires_authentication() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(
                identity()
                    .into_federation_config(unused_test_pool())
                    .await
                    .unwrap(),
            )))
            .configure(crate::api::config_services),
    )
    .await;
    // The accepted follower collection is backed by PostgreSQL and tested in the signed integration test.
    for kind in ["outbox", "following"] {
        let uri = format!("/federation/accounts/shig/{kind}");
        let body: Value =
            test::call_and_read_body_json(&app, test::TestRequest::get().uri(&uri).to_request())
                .await;
        assert_eq!(body["id"], format!("https://example.org{uri}"));
        assert_eq!(body["type"], "OrderedCollection");
        assert_eq!(body["totalItems"], 0);
        assert_eq!(body["orderedItems"], json!([]));
    }
    for uri in ["/federation/inbox", "/federation/accounts/shig/inbox"] {
        let response = test::call_service(
            &app,
            test::TestRequest::post()
                .uri(uri)
                .set_json(json!({"type": "Follow"}))
                .to_request(),
        )
        .await;
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
    let response = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/federation/accounts/alice")
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}

#[actix_web::test]
async fn disabled_federation_hides_all_discovery_endpoints() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(None::<FederationConfig<FederationContext>>))
            .configure(configure),
    )
    .await;
    for uri in [
        "/federation/accounts/shig",
        "/federation/accounts/shig/outbox",
        "/.well-known/webfinger?resource=acct:shig@example.org",
        "/.well-known/nodeinfo",
        "/nodeinfo/2.0",
    ] {
        let response =
            test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
}
