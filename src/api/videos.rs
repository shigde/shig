use crate::{
    db::{recorded_videos, streams::read::find_stream_by_uuid, DbPool},
    models::{
        auth::session::Session, error::ApiError, http::response::Body,
        user::recorded_video::RecordedVideoUpdate,
    },
    relay::state::RelayState,
};
use actix_files::NamedFile;
use actix_web::{delete, get, patch, post, web, HttpResponse, Responder};
use std::path::{Component, Path};

fn check_stream_owner(pool: &DbPool, stream: &str, owner: i32) -> Result<(), ApiError> {
    let source = find_stream_by_uuid(&mut *pool.get()?, stream.into())?;
    if source.user_id != owner {
        return Err(ApiError::Forbidden {
            error_message: "Only the stream owner can manage its videos".into(),
        });
    }
    Ok(())
}

/// Authorize native HLS requests for one replay using a path-scoped cookie.
#[post("/{uuid}/playback-session")]
pub async fn playback_session(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
    req: actix_web::HttpRequest,
) -> Result<HttpResponse, ApiError> {
    let uuid = path.into_inner();
    uuid::Uuid::parse_str(&uuid).map_err(|_| ApiError::NotFound {
        error_message: "Replay is not available".into(),
    })?;
    let video = recorded_videos::find(&mut *pool.get()?, &uuid)?;
    if !video.is_visible_to(Some(session.principal.id)) {
        return Err(ApiError::NotFound {
            error_message: "Replay is not available".into(),
        });
    }
    // The account middleware has already validated this Bearer token.
    let token = req
        .headers()
        .get(actix_web::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .map(|(_, token)| token.trim())
        .ok_or_else(|| ApiError::NotFound {
            error_message: "Replay is not available".into(),
        })?;
    let cookie = actix_web::cookie::Cookie::build("shig_replay", token.to_owned())
        .path(format!("/static/recordings/{uuid}/"))
        .http_only(true)
        .secure(req.connection_info().scheme() == "https")
        .same_site(actix_web::cookie::SameSite::Strict)
        .finish();
    Ok(HttpResponse::NoContent()
        .cookie(cookie)
        .insert_header(("Cache-Control", "private, no-store"))
        .finish())
}

/// Serve HLS files only when the replay itself is visible to this visitor.
pub async fn recording_file(
    pool: web::Data<DbPool>,
    state: web::Data<RelayState>,
    path: web::Path<(String, String)>,
    session: Option<web::ReqData<Session>>,
) -> Result<impl Responder, ApiError> {
    let (uuid, filename) = path.into_inner();
    uuid::Uuid::parse_str(&uuid).map_err(|_| ApiError::NotFound {
        error_message: "Replay file is not available".into(),
    })?;
    let relative = Path::new(&filename);
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err(ApiError::NotFound {
            error_message: "Replay file is not available".into(),
        });
    }
    let video = recorded_videos::find(&mut *pool.get()?, &uuid)?;
    if !video.is_visible_to(session.as_ref().map(|s| s.principal.id)) {
        return Err(ApiError::NotFound {
            error_message: "Replay is not available".into(),
        });
    }

    let root = state.media.storage_directory().join(&uuid);
    let requested = root.join(relative);
    let root = tokio::fs::canonicalize(root)
        .await
        .map_err(|_| ApiError::NotFound {
            error_message: "Replay file is not available".into(),
        })?;
    let file = tokio::fs::canonicalize(requested)
        .await
        .map_err(|_| ApiError::NotFound {
            error_message: "Replay file is not available".into(),
        })?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err(ApiError::NotFound {
            error_message: "Replay file is not available".into(),
        });
    }
    let named_file = NamedFile::open_async(file)
        .await
        .map_err(|_| ApiError::NotFound {
            error_message: "Replay file is not available".into(),
        })?;
    Ok(named_file
        .customize()
        .insert_header(("Cache-Control", "private, no-store")))
}

#[delete("/{uuid}")]
pub async fn delete_video(
    pool: web::Data<DbPool>,
    state: web::Data<RelayState>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let uuid = path.into_inner();
    uuid::Uuid::parse_str(&uuid).map_err(|_| ApiError::BadRequest {
        error_message: "Invalid replay UUID".into(),
    })?;
    let video = recorded_videos::find(&mut *pool.get()?, &uuid)?;
    video.require_owner(session.principal.id)?;
    let _operation = state
        .media
        .recording_operation(&video.source_stream_uuid)
        .await;
    recorded_videos::prepare_delete(&mut *pool.get()?, &uuid, session.principal.id)?;
    if let Err(error) = state.media.delete_recording_files(&uuid).await {
        recorded_videos::deletion_failed(&mut *pool.get()?, &uuid, &error.to_string())?;
        return Err(ApiError::ServiceUnavailable {
            error_message: "Replay files could not be fully deleted. Retry permanent deletion."
                .into(),
        });
    }
    recorded_videos::finish_delete(&mut *pool.get()?, &uuid, session.principal.id)?;
    Ok(HttpResponse::NoContent().finish())
}

#[get("")]
pub async fn list_owned_videos(
    pool: web::Data<DbPool>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let videos = recorded_videos::list_owned(&mut *pool.get()?, session.principal.id)?;
    Ok(HttpResponse::Ok().json(Body::new("ok", videos)))
}
#[get("/{uuid}")]
pub async fn get_video(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let video = recorded_videos::find(&mut *pool.get()?, &path)?;
    video.require_owner(session.principal.id)?;
    Ok(HttpResponse::Ok().json(Body::new("ok", video)))
}
#[get("/{uuid}")]
pub async fn get_public_video(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: Option<web::ReqData<Session>>,
) -> Result<HttpResponse, ApiError> {
    let video = recorded_videos::find(&mut *pool.get()?, &path)?;
    if !video.is_visible_to(session.as_ref().map(|s| s.principal.id)) {
        return Err(ApiError::NotFound {
            error_message: "Video is not available".into(),
        });
    }
    Ok(HttpResponse::Ok().json(Body::new("ok", video)))
}

/// Register a replay playback start. Anonymous starts are counted individually; authenticated
/// starts are deduplicated by the database per account and replay.
#[post("/{uuid}/views")]
pub async fn record_public_video_view(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: Option<web::ReqData<Session>>,
) -> Result<HttpResponse, ApiError> {
    let uuid = path.into_inner();
    uuid::Uuid::parse_str(&uuid).map_err(|_| ApiError::BadRequest {
        error_message: "Invalid replay UUID".into(),
    })?;
    let mut conn = pool.get()?;
    let video = recorded_videos::find(&mut conn, &uuid)?;
    let user_id = session.as_ref().map(|s| s.principal.id);
    if !video.is_visible_to(user_id) {
        return Err(ApiError::NotFound {
            error_message: "Video is not available".into(),
        });
    }
    let views = recorded_videos::record_view(&mut conn, &uuid, user_id)?;
    Ok(HttpResponse::Ok().json(Body::new("ok", views)))
}
#[get("/{stream}/videos")]
pub async fn list_videos(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let stream = path.into_inner();
    check_stream_owner(&pool, &stream, session.principal.id)?;
    let videos = recorded_videos::list(&mut *pool.get()?, &stream, session.principal.id)?;
    Ok(HttpResponse::Ok().json(Body::new("ok", videos)))
}
/// Create metadata only, without starting a recording.
#[post("/{stream}/videos")]
pub async fn create_video(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let video = recorded_videos::create(&mut *pool.get()?, &path, session.principal.id)?;
    Ok(HttpResponse::Created()
        .append_header(("Location", format!("/api/videos/{}", video.uuid)))
        .json(Body::new("ok", video)))
}
#[patch("/{uuid}")]
pub async fn update_video(
    pool: web::Data<DbPool>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
    body: web::Json<RecordedVideoUpdate>,
) -> Result<HttpResponse, ApiError> {
    if body.is_public == Some(true) || body.published == Some(true) {
        let mut conn = pool.get()?;
        if body.is_public == Some(true)
            && !crate::models::streaming_policy::public_content_enabled(&mut conn)?
        {
            return Err(ApiError::Forbidden {
                error_message: "Public content is disabled by the server administrator".into(),
            });
        }
        if !crate::models::streaming_policy::can_stream(&mut conn, &session.principal)? {
            return Err(ApiError::Forbidden {
                error_message: "This channel is not allowed to publish content on this server"
                    .into(),
            });
        }
    }
    let video = recorded_videos::update(&mut *pool.get()?, &path, session.principal.id, &body)?;
    Ok(HttpResponse::Ok().json(Body::new("ok", video)))
}

#[get("/{stream}/recordings/ready")]
pub async fn recording_ready(
    pool: web::Data<DbPool>,
    state: web::Data<RelayState>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let stream = path.into_inner();
    uuid::Uuid::parse_str(&stream).map_err(|_| ApiError::BadRequest {
        error_message: "Invalid stream UUID".into(),
    })?;
    check_stream_owner(&pool, &stream, session.principal.id)?;
    let channel = {
        let mut conn = pool.get()?;
        let source = find_stream_by_uuid(&mut conn, stream.clone())?;
        crate::db::channels::read::find_channel_by_id(&mut conn, source.channel_id)?
    };
    let source = recording_source(&state, &channel.uuid, &stream)
        .await
        .map_err(|error| ApiError::ServiceUnavailable {
            error_message: error.to_string(),
        })?;
    state
        .media
        .wait_recording_ready(source)
        .await
        .map_err(|error| ApiError::ServiceUnavailable {
            error_message: error.to_string(),
        })?;
    Ok(HttpResponse::NoContent()
        .append_header(("Cache-Control", "no-store"))
        .finish())
}

#[post("/{stream}/recordings")]
pub async fn start_recording(
    pool: web::Data<DbPool>,
    state: web::Data<RelayState>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let stream = path.into_inner();
    uuid::Uuid::parse_str(&stream).map_err(|_| ApiError::BadRequest {
        error_message: "Invalid stream UUID".into(),
    })?;
    check_stream_owner(&pool, &stream, session.principal.id)?;
    let _operation = state.media.recording_operation(&stream).await;
    let running = state.media.running_recording(&stream);
    recorded_videos::reconcile_recordings(
        &mut *pool.get()?,
        &stream,
        session.principal.id,
        running.as_deref(),
    )?;
    if running.is_some() {
        return Err(ApiError::Conflict {
            error_message: "A recording is already running".into(),
        });
    }
    let video = recorded_videos::create(&mut *pool.get()?, &stream, session.principal.id)?;
    let started = match recording_source(&state, &video.channel_uuid, &stream).await {
        Ok(source) => {
            state
                .media
                .start_recording(&stream, &video.uuid, source, pool.get_ref().clone())
                .await
        }
        Err(error) => Err(error),
    };
    if let Err(error) = started {
        let video =
            recorded_videos::recording_failed(&mut *pool.get()?, &video.uuid, &error.to_string())?;
        return Ok(HttpResponse::ServiceUnavailable().json(Body::new(&error.to_string(), video)));
    }
    let video = match recorded_videos::recording_started(&mut *pool.get()?, &video.uuid) {
        Ok(video) => video,
        Err(error) => {
            let _ = state.media.stop(&stream).await;
            recorded_videos::recording_failed(
                &mut *pool.get()?,
                &video.uuid,
                "Cannot persist recording start",
            )?;
            return Err(error);
        }
    };
    Ok(HttpResponse::Created()
        .append_header(("Location", format!("/api/videos/{}", video.uuid)))
        .json(Body::new("ok", video)))
}
#[post("/{uuid}/stop")]
pub async fn stop_recording(
    pool: web::Data<DbPool>,
    state: web::Data<RelayState>,
    path: web::Path<String>,
    session: web::ReqData<Session>,
) -> Result<HttpResponse, ApiError> {
    let uuid = path.into_inner();
    let video = recorded_videos::find(&mut *pool.get()?, &uuid)?;
    video.require_owner(session.principal.id)?;
    let _operation = state
        .media
        .recording_operation(&video.source_stream_uuid)
        .await;
    let video = recorded_videos::find(&mut *pool.get()?, &uuid)?;
    let running = state.media.running_recording(&video.source_stream_uuid);
    let interrupted = matches!(video.status.as_str(), "recording" | "processing")
        && running.as_deref() != Some(uuid.as_str());
    recorded_videos::reconcile_recordings(
        &mut *pool.get()?,
        &video.source_stream_uuid,
        session.principal.id,
        running.as_deref(),
    )?;
    let video = recorded_videos::find(&mut *pool.get()?, &uuid)?;
    if interrupted {
        // Return the terminal failed resource so the SDK can leave its Recording state.
        // This is an interrupted recording, never a successfully finalized replay.
        return Ok(HttpResponse::Ok().json(Body::new(
            "Recording interrupted: its worker is no longer running",
            video,
        )));
    }
    if video.status != "recording" {
        return Ok(HttpResponse::Ok().json(Body::new("ok", video)));
    }
    if let Err(error) = state.media.stop(&video.source_stream_uuid).await {
        let video =
            recorded_videos::recording_failed(&mut *pool.get()?, &uuid, &error.to_string())?;
        return Ok(HttpResponse::ServiceUnavailable().json(Body::new(&error.to_string(), video)));
    }
    // Stop waits for the HLS writer and its persisted ready/failed result.
    let video = recorded_videos::find(&mut *pool.get()?, &uuid)?;
    Ok(HttpResponse::Ok().json(Body::new("ok", video)))
}

// Resolve the recording through the same scoped subscriber view as the relay.
async fn recording_source(
    state: &RelayState,
    channel: &str,
    stream: &str,
) -> anyhow::Result<moq_mux::Source> {
    use anyhow::Context;
    let grant = moq_auth::Grant::new(
        moq_auth::Prefixes::default(),
        [stream.parse::<moq_auth::Prefix>()?]
            .into_iter()
            .collect::<moq_auth::Prefixes>(),
    );
    let granted = moq_relay::auth::Granted::new(&format!("live/{channel}"), &grant)?;
    let origin = state
        .cluster
        .subscriber(&granted)
        .context("Recording source is not authorized")?
        .consume();
    let broadcast = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        origin.request(stream, None),
    )
    .await
    .context("Timed out resolving recording source")??;
    Ok(moq_mux::Source::new(origin, broadcast))
}
