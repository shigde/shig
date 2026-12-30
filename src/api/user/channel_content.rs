use actix_web::{get, web, HttpResponse};
use crate::{db::DbPool, models::{auth::session::Session, channel_content::{ContentQuery, PageRequest}, error::ApiError, http::response::Body}};

fn channel_owner(session: &Option<web::ReqData<Session>>, channel: &str) -> Result<i32, ApiError> {
    session.as_ref().filter(|session| session.principal.channel_uuid == channel
        && matches!(session.scope, crate::models::auth::scopes::SessionScope::Account))
        .map(|session| session.principal.id)
        .ok_or_else(|| ApiError::Forbidden {error_message: "Only the channel owner can manage its content".into()})
}

#[get("/{channel_uuid}/streams")]
pub async fn streams(pool: web::Data<DbPool>, channel: web::Path<String>, query: web::Query<ContentQuery>, session: Option<web::ReqData<Session>>) -> Result<HttpResponse, ApiError> {
    let authenticated = session.is_some();
    let owner = if query.owned { Some(channel_owner(&session, &channel)?) } else { None };
    let context = format!("streams:{}:{authenticated}:{owner:?}", channel.as_str());
    let page = PageRequest::parse(&query, &context, if owner.is_some() { &["programme", "past"] } else { &["programme", "live", "upcoming"] })?;
    let result = web::block(move || {
        let mut conn = pool.get()?;
        if let Some(owner) = owner {
            crate::db::channel_content::owned_streams(&mut conn, &channel, owner, &page)
        } else {
            crate::db::channel_content::streams(&mut conn, &channel, authenticated, &page)
        }
    })
        .await.map_err(|_| ApiError::InternalServerError {error_message: "Could not load streams".into()})??;
    Ok(HttpResponse::Ok().insert_header(("Cache-Control", "private, no-store")).json(Body::new("ok", result)))
}

#[get("/{channel_uuid}/replays")]
pub async fn replays(pool: web::Data<DbPool>, channel: web::Path<String>, query: web::Query<ContentQuery>, session: Option<web::ReqData<Session>>) -> Result<HttpResponse, ApiError> {
    let authenticated = session.is_some();
    let owner = if query.owned {
        Some(channel_owner(&session, &channel)?)
    } else { None };
    let context = format!("replays:{}:{authenticated}:{owner:?}", channel.as_str());
    let page = PageRequest::parse(&query, &context, if owner.is_some() { &["all", "published", "unpublished"] } else { &["published"] })?;
    let result = web::block(move || {
        let mut conn = pool.get()?;
        if let Some(owner) = owner {
            serde_json::to_value(crate::db::channel_content::owned_replays(&mut conn, &channel, owner, &page)?)
        } else {
            serde_json::to_value(crate::db::channel_content::replays(&mut conn, &channel, authenticated, &page)?)
        }.map_err(|_| ApiError::InternalServerError {error_message: "Could not serialize replays".into()})
    }).await.map_err(|_| ApiError::InternalServerError {error_message: "Could not load replays".into()})??;
    Ok(HttpResponse::Ok().insert_header(("Cache-Control", "private, no-store")).json(Body::new("ok", result)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use actix_web::{test, App, HttpMessage};
    use diesel::r2d2::{ConnectionManager, Pool};
    use diesel::PgConnection;

    fn pool() -> web::Data<DbPool> {
        web::Data::new(Pool::builder().max_size(1).min_idle(Some(0))
            .build_unchecked(ConnectionManager::<PgConnection>::new("postgres://unused")))
    }

    #[actix_web::test]
    async fn anonymous_cannot_request_owned_replays() {
        let app = test::init_service(App::new().app_data(pool()).service(replays).service(streams)).await;
        for uri in ["/channel-a/replays?owned=true", "/channel-a/streams?owned=true&filter=past", "/channel-a/streams?owned=true"] {
            let response = test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(response.status(), actix_web::http::StatusCode::FORBIDDEN);
        }
    }

    #[actix_web::test]
    async fn another_channel_owner_cannot_request_owned_replays() {
        let app = test::init_service(App::new().app_data(pool()).wrap_fn(|req, srv| {
            use actix_web::dev::Service;
            let session: Session = serde_json::from_value(serde_json::json!({"principal": {
                "id":2,"name":"bob","email":"bob@example.test","user_uuid":"bob","user_role_id":2,
                "user_actor_id":3,"channel_id":2,"channel_uuid":"channel-b","channel_actor_id":4,"avatar":null
            }})).unwrap();
            req.extensions_mut().insert(session);
            srv.call(req)
        }).service(replays).service(streams)).await;
        for uri in ["/channel-a/replays?owned=true", "/channel-a/streams?owned=true&filter=past"] {
            let response = test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(response.status(), actix_web::http::StatusCode::FORBIDDEN);
        }
    }

    #[actix_web::test]
    async fn invalid_sizes_and_filters_are_rejected_before_database_access() {
        let app = test::init_service(App::new().app_data(pool()).service(streams).service(replays)).await;
        for uri in ["/channel-a/streams?limit=1000", "/channel-a/streams?filter=unknown", "/channel-a/streams?filter=past", "/channel-a/replays?filter=unpublished", "/channel-a/streams?cursor=invalid"] {
            let response = test::call_service(&app, test::TestRequest::get().uri(uri).to_request()).await;
            assert_eq!(response.status(), actix_web::http::StatusCode::BAD_REQUEST, "{uri}");
        }
    }
}
