use super::*;
use crate::{db::user_roles::Role, models::federation::context::unused_test_pool};
use actix_web::{test, App, HttpMessage};

fn session(role: i32) -> Session {
    serde_json::from_value(serde_json::json!({"principal": {
        "id": 1, "name": "admin", "email": "admin@example.com", "user_uuid": "admin",
        "user_role_id": role, "user_actor_id": 1, "channel_id": 1,
        "channel_uuid": "channel", "channel_actor_id": 1, "avatar": null
    }}))
    .unwrap()
}

#[actix_web::test]
async fn pending_follow_requests_require_authentication_on_the_registered_admin_route() {
    let app = test::init_service(App::new().configure(crate::api::config_services)).await;
    let response = test::call_service(
        &app,
        test::TestRequest::get()
            .uri("/api/admin/federation/follow-requests")
            .to_request(),
    )
    .await;
    assert_eq!(response.status(), 401);
    for path in [
        "/api/admin/federation/follow-requests/1/accept",
        "/api/admin/federation/follow-requests/1/reject",
    ] {
        assert_eq!(
            test::call_service(&app, test::TestRequest::post().uri(path).to_request())
                .await
                .status(),
            401
        );
    }
    assert_eq!(
        test::call_service(
            &app,
            test::TestRequest::get()
                .uri("/api/admin/federation/follow-requests/1")
                .to_request()
        )
        .await
        .status(),
        401
    );
}

#[actix_web::test]
async fn follow_decisions_require_admin_positive_ids_and_enabled_federation_before_database_access()
{
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(unused_test_pool()))
            .app_data(web::Data::new(None::<FederationConfig<FederationContext>>))
            .service(accept)
            .service(reject)
            .service(get_request),
    )
    .await;
    for role in [Role::User.val(), Role::Guest.val()] {
        for action in ["accept", "reject"] {
            let request = test::TestRequest::post()
                .uri(&format!("/federation/follow-requests/1/{action}"))
                .to_request();
            request.extensions_mut().insert(session(role));
            assert_eq!(test::call_service(&app, request).await.status(), 403);
        }
        let request = test::TestRequest::get()
            .uri("/federation/follow-requests/1")
            .to_request();
        request.extensions_mut().insert(session(role));
        assert_eq!(test::call_service(&app, request).await.status(), 403);
    }
    for action in ["accept", "reject"] {
        for (id, expected) in [(0, 400), (-1, 400), (1, 503)] {
            let request = test::TestRequest::post()
                .uri(&format!("/federation/follow-requests/{id}/{action}"))
                .to_request();
            request.extensions_mut().insert(session(Role::Admin.val()));
            assert_eq!(test::call_service(&app, request).await.status(), expected);
        }
    }
}

#[actix_web::test]
async fn pending_follow_requests_reject_nonadmins_and_bad_offsets_before_database_access() {
    let app = test::init_service(
        App::new()
            .app_data(web::Data::new(unused_test_pool()))
            .service(list),
    )
    .await;
    for role in [
        Role::User.val(),
        Role::Guest.val(),
        Role::Application.val(),
        Role::Service.val(),
    ] {
        let request = test::TestRequest::get()
            .uri("/federation/follow-requests")
            .to_request();
        request.extensions_mut().insert(session(role));
        assert_eq!(test::call_service(&app, request).await.status(), 403);
    }
    for offset in ["-1", "abc", "9223372036854775808"] {
        let request = test::TestRequest::get()
            .uri(&format!("/federation/follow-requests?offset={offset}"))
            .to_request();
        request.extensions_mut().insert(session(Role::Admin.val()));
        assert_eq!(test::call_service(&app, request).await.status(), 400);
    }
}
