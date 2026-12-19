use actix_multipart::form::MultipartForm;
use actix_web::{delete, get, patch, post, put, web, HttpResponse};
use crate::db::DbPool;
use crate::files::FilesConfig;
use crate::models::auth::session::Session;
use crate::models::error::ApiError;
use crate::models::http::MESSAGE_OK;
use crate::models::http::response::Body;
use crate::models::user::stream::Stream;
use crate::models::user::stream_form::StreamForm;

// GET api/user/stream/:id
#[get("/{uuid}")]
pub async fn get_stream(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let stream =  Stream::fetch(&pool, path.into_inner(), session.principal.clone())?;
    Ok(HttpResponse::Ok().json(Body::new("ok", stream)))
}

#[delete("/{uuid}")]
pub async fn delete_stream(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    match Stream::delete(&pool, path.into_inner(), session.principal.clone()) {
        Ok(channel) => Ok(HttpResponse::Ok().json(Body::new(MESSAGE_OK, channel))),
        Err(err) => Err(err),
    }
}

// POST api/user/stream
#[post("")]
pub async fn create_stream(
    pool: web::Data<DbPool>,
    MultipartForm(form): MultipartForm<StreamForm>,
    session: web::ReqData<Session>,
    cfg: web::Data<FilesConfig>,
) -> Result<HttpResponse, ApiError> {
    match form.save(&pool, session.principal.clone(), &cfg) {
        Ok(stream) => Ok(HttpResponse::Ok().json(Body::new(MESSAGE_OK, stream))),
        Err(err) => Err(err),
    }
}

// PUT api/user/stream
#[put("")]
pub async fn update_stream(
    pool: web::Data<DbPool>,
    MultipartForm(form): MultipartForm<StreamForm>,
    session: web::ReqData<Session>,
    cfg: web::Data<FilesConfig>,
) -> Result<HttpResponse, ApiError> {
    match form.update(&pool, session.principal.clone(), &cfg) {
        Ok(stream) => Ok(HttpResponse::Ok().json(Body::new(MESSAGE_OK, stream))),
        Err(err) => Err(err),
    }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackSettings {
    pub playback_delay: String,
}

#[patch("/{uuid}/playback")]
pub async fn set_playback_settings(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
    settings: web::Json<PlaybackSettings>,
) -> Result<HttpResponse, ApiError> {
    use crate::db::{stream_playback_settings, streams::read::find_full_stream_by_uuid};
    if !stream_playback_settings::valid(&settings.playback_delay) {
        return Err(ApiError::BadRequest { error_message: "Unsupported playback delay".into() });
    }
    let mut conn = pool.get()?;
    let stream = find_full_stream_by_uuid(&mut conn, path.into_inner())?;
    if stream.stream.user_id != session.principal.id {
        return Err(ApiError::Forbidden { error_message: "Only the stream owner can change playback settings".into() });
    }
    stream_playback_settings::set(&mut conn, stream.stream.id, &settings.playback_delay)?;
    Ok(HttpResponse::Ok().json(Body::new(MESSAGE_OK, serde_json::json!({"playbackDelay": settings.playback_delay}))))
}
