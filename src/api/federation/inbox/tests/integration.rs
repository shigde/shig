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

mod decisions;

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
    {
        let mut conn = pool.get().unwrap();
        diesel::sql_query("UPDATE actors SET actor_type='Person' WHERE id=$1")
            .bind::<diesel::sql_types::Integer, _>(remote.database_id())
            .execute(&mut conn).unwrap();
    }
    let response = test::call_service(
        &app,
        signed_request(&signer, "/federation/inbox", &follow, false)
            .await
            .to_request(),
    ).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    assert_eq!(request_count(&pool), 0);
    {
        let mut conn = pool.get().unwrap();
        diesel::sql_query("UPDATE actors SET actor_type='Application' WHERE id=$1")
            .bind::<diesel::sql_types::Integer, _>(remote.database_id())
            .execute(&mut conn).unwrap();
        // Fixture for a previous verified delivery. Public discovery is tested separately.
        db::federation::inbox::follow::insert::insert_pending(
            &mut conn, follow["id"].as_str().unwrap(), remote.database_id(), local.actor_id,
            "https://remote.example/inbox",
        ).unwrap();
    }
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
            .set_payload(r#"{"type":"Follow","tampered":true}"#)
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
    drop(conn);
    assert_pending_admin_listing(&pool, &local, remote.database_id()).await;
    decisions::run(&pool, &local, remote.database_id()).await;
}

async fn assert_pending_admin_listing(pool: &db::DbPool, local: &LocalActor, remote_id: i32) {
    use crate::{api::admin::federation::follow::requests::list, models::auth::session::Session};
    use actix_web::HttpMessage;
    use diesel::connection::SimpleConnection;

    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .service(web::scope("/api/admin").service(list)),
    )
    .await;
    let request = |offset: i64| {
        let request = test::TestRequest::get()
            .uri(&format!(
                "/api/admin/federation/follow-requests?offset={offset}"
            ))
            .to_request();
        let session: Session = serde_json::from_value(json!({"principal": {
            "id": 1, "name": "admin", "email": "admin@example.com", "user_uuid": "admin",
            "user_role_id": 1, "user_actor_id": local.actor_id, "channel_id": 1,
            "channel_uuid": "channel", "channel_actor_id": 1, "avatar": null
        }}))
        .unwrap();
        request.extensions_mut().insert(session);
        request
    };
    let response = test::call_service(&app, request(0)).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers().get("Cache-Control").unwrap(), "no-store");
    let page: serde_json::Value = test::read_body_json(response).await;
    assert_eq!(page["data"]["total"], 1);
    assert_eq!(
        page["data"]["requests"][0]["activity_id"],
        "https://remote.example/follow/1"
    );
    assert_eq!(
        page["data"]["requests"][0]["follower"]["domain"],
        "remote.example"
    );
    assert_eq!(
        page["data"]["requests"][0]["target_actor_id"],
        local.id.as_str()
    );
    assert!(page["data"]["requests"][0]["decided_at"].is_null());
    assert!(page["data"]["requests"][0]["decided_by_user_id"].is_null());

    let down = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/migrations/2026-12-27-010000_federation_follow_request_status/down.sql"
    ));
    let up = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/migrations/2026-12-27-010000_federation_follow_request_status/up.sql"
    ));
    {
        let mut conn = pool.get().unwrap();
        // A pending-only database can roll back and reapply without losing requests.
        conn.transaction::<_, diesel::result::Error, _>(|conn| conn.batch_execute(down))
            .unwrap();
        conn.transaction::<_, diesel::result::Error, _>(|conn| conn.batch_execute(up))
            .unwrap();
        assert_eq!(request_count(pool), 1);
        for invalid in [
            "UPDATE federation_follow_requests SET status='unexpected'",
            "UPDATE federation_follow_requests SET status='accepted'",
            "UPDATE federation_follow_requests SET decided_at=timezone('UTC', now())",
        ] {
            assert!(conn
                .transaction::<_, diesel::result::Error, _>(|conn| conn.batch_execute(invalid))
                .is_err());
        }
        diesel::sql_query(
            "INSERT INTO federation_follow_requests
                 (activity_id, follower_actor_id, target_actor_id, status, decided_at, verified_instance_inbox)
             SELECT 'https://remote.example/follow/admin-' || n::text, $1, $2,
                    CASE n WHEN 1 THEN 'accepted' WHEN 2 THEN 'rejected' ELSE 'pending' END,
                    CASE WHEN n <= 2 THEN timezone('UTC', now()) ELSE NULL END,
                    'https://remote.example/inbox'
             FROM generate_series(1, 52) AS n",
        )
        .bind::<diesel::sql_types::Integer, _>(remote_id)
        .bind::<diesel::sql_types::Integer, _>(local.actor_id)
        .execute(&mut conn)
        .unwrap();
        // Decisions must prevent a rollback that would discard their state.
        assert!(conn
            .transaction::<_, diesel::result::Error, _>(|conn| conn.batch_execute(down))
            .is_err());
        assert_eq!(request_count(pool), 53);
    }
    let first: serde_json::Value = test::call_and_read_body_json(&app, request(0)).await;
    let second: serde_json::Value = test::call_and_read_body_json(&app, request(50)).await;
    let past_end: serde_json::Value = test::call_and_read_body_json(&app, request(1000)).await;
    assert_eq!(first["data"]["total"], 51);
    assert_eq!(first["data"]["limit"], 50);
    assert_eq!(first["data"]["requests"].as_array().unwrap().len(), 50);
    assert_eq!(second["data"]["offset"], 50);
    assert_eq!(second["data"]["requests"].as_array().unwrap().len(), 1);
    assert_eq!(past_end["data"]["total"], 51);
    assert!(past_end["data"]["requests"].as_array().unwrap().is_empty());
    let entries: Vec<_> = first["data"]["requests"]
        .as_array()
        .unwrap()
        .iter()
        .chain(second["data"]["requests"].as_array().unwrap().iter())
        .collect();
    for entry in &entries {
        assert_eq!(entry["status"], "pending");
        assert_eq!(entry["follower"].as_object().unwrap().len(), 4);
    }
    let ids: Vec<_> = entries
        .iter()
        .map(|entry| entry["id"].as_i64().unwrap())
        .collect();
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
    // Equal timestamps are deliberately used to exercise the ID tie-breaker.
    diesel::sql_query("UPDATE federation_follow_requests SET status='rejected', decided_at=timezone('UTC', now()) WHERE status='pending'")
        .execute(&mut pool.get().unwrap()).unwrap();
    let empty: serde_json::Value = test::call_and_read_body_json(&app, request(0)).await;
    assert_eq!(empty["data"]["total"], 0);
    assert!(empty["data"]["requests"].as_array().unwrap().is_empty());
}
