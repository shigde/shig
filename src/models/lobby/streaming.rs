use crate::db::channels::read::find_channel_by_uuid;
use crate::db::lobbies::read::find_lobby_by_channel_id;
use crate::db::streams::read::find_stream_by_uuid;
use crate::db::DbPool;
use crate::models::auth::session::Principal;
use crate::models::error::ApiError;
use crate::sfu::{lobby::KickPeer, peer::PeerId, PublishLobbyStream, Sfu};
use actix::Addr;
use actix_web::web;
use moq_relay::auth::Granted as AuthToken;

pub(crate) async fn publish(
    pool: &web::Data<DbPool>,
    channel_uuid: String,
    stream_uuid: String,
    user: Principal,
    sfu_addr: web::Data<Addr<Sfu>>,
    publishing: bool,
) -> Result<(), ApiError> {
    let mut conn = pool.get()?;
    let db_channel = find_channel_by_uuid(&mut conn, channel_uuid.clone())?;
    let db_lobby = find_lobby_by_channel_id(&mut conn, db_channel.id)?;
    let db_stream = find_stream_by_uuid(&mut conn, stream_uuid.clone())?;

    if db_stream.channel_id != db_channel.id {
        return Err(ApiError::Conflict {
            error_message: format!(
                "stream is not part of this channel channel_uuid={}, stream_uuid={}, user_uuid={}",
                channel_uuid, stream_uuid, user.user_uuid
            ),
        });
    }

    let is_owner = db_lobby.user_id == user.id;

    if !is_owner {
        return Err(ApiError::Forbidden {
            error_message: format!(
                "user is not allowed to start streaming channel_uuid={}, stream_uuid={}, user_uuid={}",
                channel_uuid, stream_uuid, user.user_uuid
            ),
        });
    }

    if !db_lobby.is_open || db_lobby.stream_id != Some(db_stream.id) {
        return Err(ApiError::Forbidden {
            error_message: format!(
                "Streaming can't start, Lobby is not open, channel_uuid={}, stream_uuid={}, user_uuid={}",
                channel_uuid, stream_uuid, user.user_uuid
            ),
        });
    }

    if publishing && !crate::models::streaming_policy::can_stream(&mut conn, &user)? {
        return Err(ApiError::Forbidden {
            error_message: "This channel is not allowed to publish streams on this server".into(),
        });
    }

    let mut auth_token = None;
    if publishing {
        let token = internal_publish_token(&channel_uuid, &stream_uuid);
        auth_token = Some(token);
    }

    sfu_addr
        .send(PublishLobbyStream {
            publishing,
            lobby_uuid: db_lobby.uuid.clone(),
            auth_token
        })
        .await
        .map_err(|e| {
            let error_message = format!(
                "internal message error on publish {} streaming, channel_uuid={}, stream_uuid={}, user_uuid={}",
                publishing, channel_uuid, stream_uuid, user.user_uuid
            );
            log::error!("{}: {}", error_message, e);
            ApiError::InternalServerError { error_message }
        })??;

    if !publishing {
        let devices = crate::db::device_grants::delete::revoke_stream(&mut conn, db_stream.id)?;
        for device in devices {
            sfu_addr.do_send(KickPeer {
                host_uuid: user.user_uuid.clone(),
                id: PeerId::new(device.to_string()),
            });
        }
    }
    crate::models::inbox::stream_state(
        &mut conn,
        db_stream.id,
        publishing,
        &user.name,
        &db_stream.title,
    )?;
    Ok(())
}
fn internal_publish_token(channel_id: &str, _stream_id: &str) -> AuthToken {
    AuthToken::new(
        &format!("live/{}", channel_id),
        &moq_auth::Grant::new(
            ["".parse().expect("valid publish pattern")]
                .into_iter()
                .collect::<moq_auth::Prefixes>(),
            moq_auth::Prefixes::default(),
        ),
    )
    .expect("valid internal relay grant")
}
