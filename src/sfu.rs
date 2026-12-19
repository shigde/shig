use crate::relay::state::RelayState;
use crate::sfu::config::SfuConfig;
use crate::sfu::db::message::SetLobbyOffline;
use crate::sfu::db::DbActor;
use crate::sfu::error::{SfuError, SfuResult};
use crate::sfu::lobby::{
    KickPeer, LeavePeer, Lobby, LobbyShutdown, Publish, PublishStream, Subscribe, SubscribeKind,
};
use crate::sfu::rtc::PortAllocator;
use actix::prelude::*;
use diesel::r2d2::{ConnectionManager, Pool};
use diesel::PgConnection;
use futures_util::future::join_all;
use moq_relay::auth::Granted as AuthToken;
use std::collections::HashMap;

pub mod config;
pub mod db;
pub mod error;
pub mod lobby;
pub(crate) mod media;
pub(crate) mod metrics;
mod message;
pub mod peer;
pub(crate) mod relay;
mod rtc;

pub struct Sfu {
    config: SfuConfig,
    lobbies: Box<HashMap<String, Addr<Lobby>>>,
    shutting_down: bool,
    db_actor: Addr<DbActor>,
    relay_state: RelayState,
    port_allocator: PortAllocator,
}

impl Sfu {
    pub fn new(
        config: SfuConfig,
        pool: Pool<ConnectionManager<PgConnection>>,
        relay_state: RelayState,
    ) -> Sfu {
        let lobbies = Box::new(HashMap::new());
        let db_actor = SyncArbiter::start(1, move || DbActor::new(pool.clone()));
        let port_allocator = PortAllocator::new(config.port_min, config.port_max);
        Sfu {
            config,
            lobbies,
            relay_state,
            shutting_down: false,
            db_actor,
            port_allocator,
        }
    }
}

// Provide Actor implementation for our SFU
impl Actor for Sfu {
    type Context = Context<Self>;

    fn started(&mut self, _ctx: &mut Context<Self>) {
        log::debug!("Sfu actor is alive");
    }

    fn stopping(&mut self, _ctx: &mut Context<Self>) -> Running {
        log::debug!("Sfu actor is stopping");
        Running::Stop
    }

    fn stopped(&mut self, _ctx: &mut Context<Self>) {
        log::debug!("Sfu actor is stopped");
    }
}

#[derive(Message)]
#[rtype(result = " SfuResult<String>")]
pub struct PublishLobby {
    pub offer: String,
    pub lobby_uuid: String,
    pub stream_uuid: String,
    pub user_uuid: String,
    pub host_uuid: String,
    pub role: peer::PeerRole,
}

impl Handler<PublishLobby> for Sfu {
    type Result = ResponseActFuture<Self, SfuResult<String>>;

    fn handle(&mut self, msg: PublishLobby, ctx: &mut Self::Context) -> Self::Result {
        if self.shutting_down {
            return Box::pin(fut::err(SfuError::LobbyError(crate::sfu::error::LobbyError::Closing)));
        }
        let lobby_uuid = msg.lobby_uuid.clone();

        let lobby_addr = match self.lobbies.get(&lobby_uuid) {
            None => {
                if !matches!(msg.role, peer::PeerRole::Host) {
                    return Box::pin(fut::err(SfuError::LobbyError(crate::sfu::error::LobbyError::HostAbsent)));
                }
                let lobby_addr = Lobby::new(
                    msg.lobby_uuid.clone(),
                    msg.stream_uuid.clone(),
                    msg.host_uuid.clone(),
                    self.config.clone(),
                    ctx.address(),
                    self.db_actor.clone(),
                    self.relay_state.clone(),
                    self.port_allocator.clone(),
                )
                .start();
                self.lobbies.insert(lobby_uuid.clone(), lobby_addr.clone());
                metrics::set_active_lobbies(self.lobbies.len());
                lobby_addr.clone()
            }
            Some(lobby_addr) => lobby_addr.clone(),
        };

        log::debug!("peer joining lobby, peer_id={}, lobby_id={}", msg.user_uuid, lobby_uuid);
        let request = lobby_addr.send(Publish {
            user_uuid: msg.user_uuid,
            stream_uuid: msg.stream_uuid,
            offer: msg.offer,
            role: msg.role,
        });

        let fut = async move {
            match request.await {
                Ok(val) => match val {
                    Ok(answer) => Ok(answer),
                    Err(e) => Err(SfuError::LobbyError(e)),
                },
                Err(e) => Err(SfuError::LobbyMailboxError(e)),
            }
        }
        .into_actor(self);

        Box::pin(fut)
    }
}

impl Handler<KickPeer> for Sfu {
    type Result = ();

    fn handle(&mut self, msg: KickPeer, _: &mut Self::Context) {
        for lobby in self.lobbies.values() {
            lobby.do_send(msg.clone());
        }
    }
}

#[derive(Message)]
#[rtype(result = " SfuResult<String>")]
pub struct SubscribeLobby {
    pub kind: SubscribeKind,
    pub answer: Option<String>,
    pub lobby_uuid: String,
    pub user_uuid: String,
}

#[derive(Message)]
#[rtype(result = "Result<bool, actix::MailboxError>")]
pub struct HostPresence {
    pub lobby_uuid: String,
    pub stream_uuid: String,
}

impl Handler<HostPresence> for Sfu {
    type Result = ResponseFuture<Result<bool, actix::MailboxError>>;

    fn handle(&mut self, msg: HostPresence, _: &mut Self::Context) -> Self::Result {
        let lobby = self.lobbies.get(&msg.lobby_uuid).cloned();
        let closing = self.shutting_down;
        Box::pin(async move {
            match lobby {
                Some(lobby) if !closing => lobby.send(lobby::HostPresence { stream_uuid: msg.stream_uuid }).await,
                _ => Ok(false),
            }
        })
    }
}

impl Handler<SubscribeLobby> for Sfu {
    type Result = ResponseActFuture<Self, SfuResult<String>>;

    fn handle(&mut self, msg: SubscribeLobby, _ctx: &mut Self::Context) -> Self::Result {
        let lobby_uuid = msg.lobby_uuid.clone();
        let kind = msg.kind;

        let lobby_addr = match self.lobbies.get(&lobby_uuid) {
            None => {
                return Box::pin(fut::err(SfuError::LobbyNotExists()));
            }
            Some(lobby_addr) => lobby_addr.clone(),
        };

        let user_uuid = msg.user_uuid.clone();
        let answer = msg.answer.clone();
        let fut = async move {
            log::debug!(
                "peer subscribing lobby,  peer_id={}, lobby_id={}, kind={}",
                user_uuid.clone(),
                lobby_uuid.clone(),
                kind,
            );
            let result = lobby_addr
                .send(Subscribe {
                    kind,
                    user_uuid,
                    answer,
                })
                .await;

            match result {
                Ok(val) => match val {
                    Ok(answer) => Ok(answer),
                    Err(e) => Err(SfuError::LobbyError(e)),
                },
                Err(e) => Err(SfuError::LobbyMailboxError(e)),
            }
        }
        .into_actor(self);

        Box::pin(fut)
    }
}

#[derive(Message)]
#[rtype(result = " SfuResult<()>")]
pub struct LeaveLobby {
    pub lobby_uuid: String,
    pub user_uuid: String,
}

impl Handler<LeaveLobby> for Sfu {
    type Result = ResponseActFuture<Self, SfuResult<()>>;

    fn handle(&mut self, msg: LeaveLobby, _: &mut Self::Context) -> Self::Result {
        let lobby_uuid = msg.lobby_uuid.clone();

        let lobby_addr = match self.lobbies.get(&lobby_uuid) {
            None => {
                return Box::pin(fut::err(SfuError::LobbyNotExists()));
            }
            Some(lobby_addr) => lobby_addr.clone(),
        };

        let user_uuid = msg.user_uuid.clone();
        let fut = async move {
            log::debug!(
                "peer leave lobby, peer_id={}, lobby_id={}",
                user_uuid.clone(),
                lobby_uuid.clone(),
            );
            let result = lobby_addr.send(LeavePeer { user_uuid }).await;

            match result {
                Ok(val) => match val {
                    Ok(_) => Ok(()),
                    Err(e) => Err(SfuError::LobbyError(e)),
                },
                Err(e) => Err(SfuError::LobbyMailboxError(e)),
            }
        }
        .into_actor(self);

        Box::pin(fut)
    }
}

#[derive(Message)]
#[rtype(result = " SfuResult<()>")]
pub struct PublishLobbyStream {
    pub lobby_uuid: String,
    pub publishing: bool,
    pub auth_token: Option<AuthToken>,
}

impl Handler<PublishLobbyStream> for Sfu {
    type Result = ResponseActFuture<Self, SfuResult<()>>;

    fn handle(&mut self, msg: PublishLobbyStream, _: &mut Self::Context) -> Self::Result {
        let lobby_uuid = msg.lobby_uuid.clone();

        let lobby_addr = match self.lobbies.get(&lobby_uuid) {
            None => {
                return Box::pin(fut::err(SfuError::LobbyNotExists()));
            }
            Some(lobby_addr) => lobby_addr.clone(),
        };

        let fut = async move {
            let is_publishing = msg.publishing;
            log::debug!(
                "handle lobby streaming: publishing: {}, lobby_id={}",
                is_publishing,
                lobby_uuid.clone()
            );

            let result = lobby_addr
                .send(PublishStream {
                    publishing: msg.publishing,
                    auth_token: msg.auth_token,
                })
                .await;

            match result {
                Ok(val) => match val {
                    Ok(_) => Ok(()),
                    Err(e) => Err(SfuError::LobbyError(e)),
                },
                Err(e) => Err(SfuError::LobbyMailboxError(e)),
            }
        }
        .into_actor(self);

        Box::pin(fut)
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct Shutdown {}

impl Handler<Shutdown> for Sfu {
    type Result = ResponseActFuture<Self, ()>;

    fn handle(&mut self, _msg: Shutdown, _ctx: &mut Self::Context) -> Self::Result {
        self.shutting_down = true;

        let lobbies: Vec<_> = self.lobbies.values().cloned().collect();
        let lobby_ids: Vec<_> = self.lobbies.keys().cloned().collect();
        let db_actor = self.db_actor.clone();

        Box::pin(
            async move {
                let lobby_shutdowns = lobbies
                    .into_iter()
                    .map(|lobby| lobby.send(LobbyShutdown {}));

                let _ = join_all(lobby_shutdowns).await;

                for lobby_uuid in lobby_ids {
                    let _ = db_actor.send(SetLobbyOffline { lobby_uuid }).await;
                }

            }
            .into_actor(self)
            .map(|_, _act, ctx| {
                ctx.stop();
            }),
        )
    }
}

#[derive(Message)]
#[rtype(result = "()")]
pub struct LobbyStopped {
    id: String,
}

impl Handler<LobbyStopped> for Sfu {
    type Result = ();

    fn handle(&mut self, msg: LobbyStopped, ctx: &mut Context<Self>) {
        self.lobbies.remove(&msg.id);
        metrics::set_active_lobbies(self.lobbies.len());
        metrics::remove_active_lobby_peers(&msg.id);
        self.db_actor.do_send(SetLobbyOffline {
            lobby_uuid: msg.id.to_string(),
        });

        if self.shutting_down && self.lobbies.is_empty() {
            ctx.stop();
        }
    }
}
