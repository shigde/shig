//! Requires an empty, dedicated PostgreSQL test database; never use a real instance database.
use super::*;
use crate::{
    db::{self, actors::read::find_actor_by_id},
    models::federation::actors::{InstanceActor, RemoteActorDocument},
    util::rsa::KeyPair,
};
use activitypub_federation::{
    config::Data,
    traits::{Actor, Object},
};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Text},
};
use url::Url;

struct Signer {
    id: Url,
    keys: KeyPair,
}
impl std::fmt::Debug for Signer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TestSigner")
    }
}
#[async_trait::async_trait]
impl Object for Signer {
    type DataType = ();
    type Kind = InstanceActor;
    type Error = anyhow::Error;
    async fn read_from_id(_: Url, _: &Data<()>) -> anyhow::Result<Option<Self>> {
        anyhow::bail!("signing fixture only")
    }
    async fn into_json(self, _: &Data<()>) -> anyhow::Result<Self::Kind> {
        anyhow::bail!("signing fixture only")
    }
    async fn verify(_: &Self::Kind, _: &Url, _: &Data<()>) -> anyhow::Result<()> {
        anyhow::bail!("signing fixture only")
    }
    async fn from_json(_: Self::Kind, _: &Data<()>) -> anyhow::Result<Self> {
        anyhow::bail!("signing fixture only")
    }
}
impl Actor for Signer {
    fn id(&self) -> Url {
        self.id.clone()
    }
    fn public_key_pem(&self) -> &str {
        &self.keys.public_key
    }
    fn private_key_pem(&self) -> Option<String> {
        Some(self.keys.private_key.clone())
    }
    fn inbox(&self) -> Url {
        self.id.join("inbox").unwrap()
    }
}

async fn signed_request(
    signer: &Signer,
    path: &str,
    body: &serde_json::Value,
    corrupt_signature: bool,
) -> test::TestRequest {
    let wrong_key = corrupt_signature.then(|| Signer {
        id: signer.id.clone(),
        keys: KeyPair::new().unwrap(),
    });
    let signer = wrong_key.as_ref().unwrap_or(signer);
    let config = FederationConfig::builder()
        .domain("remote.example")
        .app_data(())
        .signed_fetch_actor(signer)
        .build()
        .await
        .unwrap();
    let bytes = serde_json::to_vec(body).unwrap();
    let client = reqwest_middleware::ClientWithMiddleware::from(reqwest::Client::new());
    let builder = client
        .post(format!("https://example.org{path}"))
        .header("Host", "example.org")
        .header("Content-Type", "application/activity+json")
        .header(
            "Date",
            chrono::Utc::now()
                .format("%a, %d %b %Y %H:%M:%S GMT")
                .to_string(),
        );
    let signed = config
        .to_request_data()
        .sign_request(builder, bytes.clone().into())
        .await
        .unwrap();
    let mut incoming = test::TestRequest::post().uri(path);
    for (name, value) in signed.headers() {
        incoming = incoming.insert_header((name.as_str(), value.to_str().unwrap()));
    }
    incoming.set_payload(bytes)
}

#[derive(diesel::QueryableByName)]
struct Count {
    #[diesel(sql_type = BigInt)]
    count: i64,
}
#[derive(diesel::QueryableByName)]
struct Pending {
    #[diesel(sql_type = Text)]
    status: String,
}
fn request_count(pool: &db::DbPool) -> i64 {
    diesel::sql_query("SELECT count(*) AS count FROM federation_follow_requests")
        .get_result::<Count>(&mut pool.get().unwrap())
        .unwrap()
        .count
}

#[actix_web::test]
#[ignore = "Requires SHIG_FEDERATION_TEST_DATABASE_URL pointing to an empty dedicated PostgreSQL database"]
async fn signed_follows_are_pending_deduplicated_and_never_automatically_accepted() {
    let url = std::env::var("SHIG_FEDERATION_TEST_DATABASE_URL")
        .expect("dedicated test database required");
    let pool = diesel::r2d2::Pool::builder()
        .max_size(4)
        .min_idle(Some(0))
        .build(diesel::r2d2::ConnectionManager::<diesel::PgConnection>::new(url))
        .unwrap();
    let local = {
        let mut conn = pool.get().unwrap();
        #[derive(diesel::QueryableByName)]
        struct DatabaseName {
            #[diesel(sql_type = Text)]
            name: String,
        }
        let database = diesel::sql_query("SELECT current_database() AS name")
            .get_result::<DatabaseName>(&mut conn)
            .unwrap();
        assert!(
            database.name.ends_with("_test"),
            "database name must end in _test"
        );
        let tables = diesel::sql_query(
            "SELECT count(*) AS count FROM information_schema.tables WHERE table_schema='public'",
        )
        .get_result::<Count>(&mut conn)
        .unwrap();
        assert_eq!(
            tables.count, 0,
            "refusing to migrate a nonempty test database"
        );
        db::run_migrations(&mut conn).unwrap();
        assert_eq!(
            request_count(&pool),
            0,
            "use an empty dedicated test database"
        );
        let instance = db::instances::create::upsert_new_instance(
            &mut conn,
            "shig",
            true,
            "example.org",
            true,
            None,
        )
        .unwrap();
        let actor = find_actor_by_id(&mut conn, instance.actor_id).unwrap();
        LocalActor::from_records(instance, actor).unwrap()
    };
    // Debug allows fictional test domains without DNS requests; production never enables it.
    let config = FederationConfig::builder()
        .domain("example.org")
        .app_data(FederationContext {
            local: local.clone(),
            pool: pool.clone(),
        })
        .debug(true)
        .build()
        .await
        .unwrap();
    let signer = Signer {
        id: Url::parse("https://remote.example/actor").unwrap(),
        keys: KeyPair::new().unwrap(),
    };
    let remote: RemoteActorDocument = serde_json::from_value(json!({
        "id":signer.id, "type":"Application", "preferredUsername":"remote",
        "inbox":"https://remote.example/inbox", "outbox":"https://remote.example/outbox",
        "publicKey": {"id":"https://remote.example/actor#main-key", "owner":signer.id, "publicKeyPem":signer.keys.public_key}
    })).unwrap();
    let mut wrong_owner = remote.clone();
    wrong_owner.public_key.owner = Url::parse("https://someone.example/actor").unwrap();
    assert!(
        RemoteActor::from_json(wrong_owner, &config.to_request_data())
            .await
            .is_err()
    );
    let remote = RemoteActor::from_json(remote, &config.to_request_data())
        .await
        .unwrap();
    assert!(remote.private_key_pem().is_none());
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(Some(config)))
            .configure(crate::api::config_services),
    )
    .await;
    let follow = json!({"@context":"https://www.w3.org/ns/activitystreams", "type":"Follow",
        "id":"https://remote.example/follow/1", "actor":signer.id, "object":local.id});
    let response = test::call_service(
        &app,
        signed_request(&signer, "/federation/inbox", &follow, false)
            .await
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        test::read_body(response).await.is_empty(),
        "receipt must not be an ActivityPub Accept"
    );
    assert_eq!(request_count(&pool), 1);
    // Same delivery through the actor inbox does not create another request.
    let response = test::call_service(
        &app,
        signed_request(&signer, "/federation/accounts/shig/inbox", &follow, false)
            .await
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(request_count(&pool), 1);
    // Concurrent duplicate deliveries also leave exactly one pending request.
    let first = signed_request(&signer, "/federation/inbox", &follow, false)
        .await
        .to_request();
    let second = signed_request(&signer, "/federation/inbox", &follow, false)
        .await
        .to_request();
    let (a, b) = futures::join!(
        test::call_service(&app, first),
        test::call_service(&app, second)
    );
    assert_eq!(a.status(), StatusCode::OK);
    assert_eq!(b.status(), StatusCode::OK);
    assert_eq!(request_count(&pool), 1);
    let response = test::call_service(
        &app,
        signed_request(&signer, "/federation/inbox", &follow, true)
            .await
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let mut wrong_target = follow.clone();
    wrong_target["id"] = json!("https://remote.example/follow/wrong");
    wrong_target["object"] = json!("https://example.org/federation/accounts/someone-else");
    let response = test::call_service(
        &app,
        signed_request(&signer, "/federation/inbox", &wrong_target, false)
            .await
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let mut unsupported = follow.clone();
    unsupported["type"] = json!("Accept");
    let response = test::call_service(
        &app,
        signed_request(&signer, "/federation/inbox", &unsupported, false)
            .await
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let response = test::call_service(
        &app,
        signed_request(&signer, "/federation/inbox", &follow, false)
            .await
            .set_payload("tampered body")
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(request_count(&pool), 1);
    let states = diesel::sql_query("SELECT status FROM federation_follow_requests")
        .load::<Pending>(&mut pool.get().unwrap())
        .unwrap();
    assert!(states.iter().all(|row| row.status == "pending"));
    let followers: serde_json::Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri("/federation/accounts/shig/followers")
            .to_request(),
    )
    .await;
    assert_eq!(followers["totalItems"], 0);
    let mut conn = pool.get().unwrap();
    assert!(find_actor_by_id(&mut conn, local.actor_id)
        .unwrap()
        .private_key
        .is_some());
    assert!(find_actor_by_id(&mut conn, remote.database_id())
        .unwrap()
        .private_key
        .is_none());
}
