use super::*;
use crate::{
    api::admin::federation::follow::requests::{accept, get_request, reject},
    models::{
        auth::session::Session,
        federation::outbox::follow::{delivery, responses::DeliveryStatus},
    },
};
use actix_web::HttpMessage;
use std::sync::{
    atomic::{AtomicU16, Ordering},
    Arc, Mutex,
};

#[derive(QueryableByName)]
struct Id {
    #[diesel(sql_type = BigInt)]
    id: i64,
}

pub(super) async fn run(pool: &db::DbPool, local: &LocalActor, remote_id: i32) {
    let (admin, accept_id, reject_id, race_id) = {
        let mut conn = pool.get().unwrap();
        let admin = db::users::create::create_new_user(
            &mut conn,
            "federation-admin",
            "federation-admin@example.org",
            "test-only-password",
            db::user_roles::Role::Admin,
            true,
        )
        .unwrap();
        // Prior listing fixtures exercised decision statuses without sending any activities.
        diesel::sql_query("UPDATE federation_follow_requests SET status='rejected', decided_at=timezone('UTC', now()) WHERE status='accepted'")
            .execute(&mut conn).unwrap();
        let mut insert = |name| {
            let activity = format!("https://remote.example/follow/{name}");
            db::federation::inbox::follow::insert::insert_pending(
                &mut conn,
                &activity,
                remote_id,
                local.actor_id,
                "https://remote.example/inbox",
            )
            .unwrap();
            diesel::sql_query("SELECT id FROM federation_follow_requests WHERE activity_id=$1")
                .bind::<Text, _>(activity)
                .get_result::<Id>(&mut conn)
                .unwrap()
                .id
        };
        let a = insert("admin-accept");
        let r = insert("admin-reject");
        let race = insert("admin-race");
        (admin, a, r, race)
    };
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
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(Some(config)))
            .service(
                web::scope("/api/admin")
                    .service(accept)
                    .service(reject)
                    .service(get_request),
            )
            .configure(crate::api::federation::discovery::configure),
    )
    .await;
    let session: Session = serde_json::from_value(json!({"principal": {
        "id": admin.id, "name": "admin", "email": "federation-admin@example.org", "user_uuid": admin.user_uuid,
        "user_role_id": 1, "user_actor_id": admin.actor_id, "channel_id": 1,
        "channel_uuid": "channel", "channel_actor_id": 1, "avatar": null
    }})).unwrap();
    let decision = |id, action| {
        let request = test::TestRequest::post()
            .uri(&format!(
                "/api/admin/federation/follow-requests/{id}/{action}"
            ))
            .to_request();
        request.extensions_mut().insert(session.clone());
        request
    };
    let detail = |id| {
        let request = test::TestRequest::get()
            .uri(&format!("/api/admin/federation/follow-requests/{id}"))
            .to_request();
        request.extensions_mut().insert(session.clone());
        request
    };
    assert_eq!(
        test::call_service(&app, decision(i64::MAX, "accept"))
            .await
            .status(),
        404
    );
    let accepted: serde_json::Value =
        test::call_and_read_body_json(&app, decision(accept_id, "accept")).await;
    assert_eq!(accepted["data"]["status"], "accepted");
    assert_eq!(accepted["data"]["decided_by_user_id"], admin.id);
    assert!(accepted["data"]["decided_at"].is_string());
    assert_eq!(accepted["data"]["delivery"]["status"], "pending");
    let again: serde_json::Value =
        test::call_and_read_body_json(&app, decision(accept_id, "accept")).await;
    assert_eq!(again, accepted);
    assert_eq!(
        test::call_service(&app, decision(accept_id, "reject"))
            .await
            .status(),
        409
    );
    let rejected: serde_json::Value =
        test::call_and_read_body_json(&app, decision(reject_id, "reject")).await;
    assert_eq!(rejected["data"]["status"], "rejected");
    assert_eq!(
        test::call_service(&app, decision(reject_id, "accept"))
            .await
            .status(),
        409
    );

    // Recheck the real database role and active flag, not just the supplied session snapshot.
    for sql in [
        "UPDATE users SET user_role_id=2 WHERE id=$1",
        "UPDATE users SET user_role_id=1, active=false WHERE id=$1",
    ] {
        diesel::sql_query(sql)
            .bind::<diesel::sql_types::Integer, _>(admin.id)
            .execute(&mut pool.get().unwrap())
            .unwrap();
        assert_eq!(
            test::call_service(&app, decision(race_id, "accept"))
                .await
                .status(),
            403
        );
    }
    diesel::sql_query("UPDATE users SET user_role_id=1, active=true WHERE id=$1")
        .bind::<diesel::sql_types::Integer, _>(admin.id)
        .execute(&mut pool.get().unwrap())
        .unwrap();
    let (a, b) = futures::join!(
        test::call_service(&app, decision(race_id, "accept")),
        test::call_service(&app, decision(race_id, "reject"))
    );
    assert!(
        (a.status().as_u16() == 200 && b.status().as_u16() == 409)
            || (a.status().as_u16() == 409 && b.status().as_u16() == 200)
    );
    let count = diesel::sql_query("SELECT count(*) AS count FROM federation_follow_responses")
        .get_result::<Count>(&mut pool.get().unwrap())
        .unwrap()
        .count;
    assert_eq!(count, 3);
    let followers: serde_json::Value = test::call_and_read_body_json(
        &app,
        test::TestRequest::get()
            .uri("/federation/accounts/shig/followers")
            .to_request(),
    )
    .await;
    assert_eq!(followers["totalItems"], 1);
    assert_eq!(
        followers["orderedItems"],
        json!(["https://remote.example/actor"])
    );

    let sent = Arc::new(Mutex::new(Vec::new()));
    let status = Arc::new(AtomicU16::new(503));
    let context = FederationContext {
        local: local.clone(),
        pool: pool.clone(),
    };
    let (sender, observed) =
        delivery::tests::sender_config(context.clone(), sent.clone(), status.clone()).await;
    assert!(delivery::process_one(&sender, &observed).await.unwrap());
    let failed_attempt: serde_json::Value =
        test::call_and_read_body_json(&app, detail(accept_id)).await;
    assert_eq!(failed_attempt["data"]["status"], "accepted");
    assert_eq!(failed_attempt["data"]["delivery"]["status"], "pending");
    assert_eq!(failed_attempt["data"]["delivery"]["last_http_status"], 503);
    assert_eq!(failed_attempt["data"]["delivery"]["attempts"], 1);

    // A new sender instance reloads the same saved response after a simulated restart.
    drop(sender);
    status.store(202, Ordering::Relaxed);
    diesel::sql_query("UPDATE federation_follow_responses SET next_attempt_at=timezone('UTC',now())-interval '1 day' WHERE request_id=$1")
        .bind::<BigInt, _>(accept_id).execute(&mut pool.get().unwrap()).unwrap();
    let (sender, observed) =
        delivery::tests::sender_config(context, sent.clone(), status.clone()).await;
    assert!(delivery::process_one(&sender, &observed).await.unwrap());
    let delivered: serde_json::Value = test::call_and_read_body_json(&app, detail(accept_id)).await;
    assert_eq!(delivered["data"]["delivery"]["status"], "delivered");
    assert_eq!(delivered["data"]["delivery"]["attempts"], 2);
    assert_eq!(
        delivered["data"]["delivery"]["activity_id"],
        accepted["data"]["delivery"]["activity_id"]
    );
    {
        let messages = sent.lock().unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(
            messages[0].body().unwrap().as_bytes(),
            messages[1].body().unwrap().as_bytes()
        );
    }
    status.store(403, Ordering::Relaxed);
    diesel::sql_query("UPDATE federation_follow_responses SET next_attempt_at=timezone('UTC',now())-interval '1 day' WHERE request_id=$1")
        .bind::<BigInt, _>(reject_id).execute(&mut pool.get().unwrap()).unwrap();
    assert!(delivery::process_one(&sender, &observed).await.unwrap());
    let failed: serde_json::Value = test::call_and_read_body_json(&app, detail(reject_id)).await;
    assert_eq!(failed["data"]["status"], "rejected");
    assert_eq!(failed["data"]["delivery"]["status"], "failed");
    assert_eq!(failed["data"]["delivery"]["last_http_status"], 403);

    use crate::db::federation::outbox::follow::{claim, update};
    let leased = claim::next(&mut pool.get().unwrap(), local.actor_id)
        .unwrap()
        .unwrap();
    assert_eq!(leased.request_id, race_id);
    assert!(claim::next(&mut pool.get().unwrap(), local.actor_id)
        .unwrap()
        .is_none());
    diesel::sql_query("UPDATE federation_follow_responses SET lease_until=timezone('UTC',now())-interval '1 second' WHERE request_id=$1")
        .bind::<BigInt, _>(race_id).execute(&mut pool.get().unwrap()).unwrap();
    let reclaimed = claim::next(&mut pool.get().unwrap(), local.actor_id)
        .unwrap()
        .unwrap();
    assert_ne!(leased.claim_token, reclaimed.claim_token);
    assert!(!update::finish(
        &mut pool.get().unwrap(),
        &leased,
        DeliveryStatus::Delivered,
        Some(202)
    )
    .unwrap());
    assert!(update::finish(
        &mut pool.get().unwrap(),
        &reclaimed,
        DeliveryStatus::Failed,
        Some(403)
    )
    .unwrap());
    assert!(!delivery::process_one(&sender, &observed).await.unwrap());
    // Redelivery of an already decided Follow never reopens it or creates another response.
    crate::db::federation::inbox::follow::insert::insert_pending(
        &mut pool.get().unwrap(),
        "https://remote.example/follow/admin-accept",
        remote_id,
        local.actor_id,
        "https://remote.example/inbox",
    )
    .unwrap();
    let unchanged: serde_json::Value = test::call_and_read_body_json(&app, detail(accept_id)).await;
    assert_eq!(unchanged["data"]["status"], "accepted");
    assert_eq!(unchanged["data"]["delivery"]["attempts"], 2);
}
