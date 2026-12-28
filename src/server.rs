mod error;

use crate::api;
use crate::db::DbConfig;
use crate::ephemeral::state::EphemeralState;
use crate::federation::FederationConfig;
use crate::files::FilesConfig;
use crate::models::auth::jwt::JWTConfig;
use crate::models::mail::config::MailConfig;
use crate::relay::config::RelayConfig;
use crate::relay::state::RelayState;
use crate::server::error::ServerResult;
use crate::sfu::config::SfuConfig;
use crate::sfu::Sfu;
use actix::Addr;
use actix_web::dev::Server;
use actix_web::{get, web, App, HttpRequest, HttpServer, Responder};
use diesel::r2d2::{ConnectionManager, Pool};
use diesel::PgConnection;
use openssl::ssl::{SslAcceptor, SslFiletype, SslMethod};
use serde::Deserialize;
use std::fs;
use std::io;

#[get("/")]
async fn index(_req: HttpRequest) -> impl Responder {
    "Welcome on Shig Server!"
}

// Top level struct to hold the TOML data.
#[derive(Deserialize, Clone, Debug)]
pub struct ConfigFile {
    pub server: ServerConfig,
    pub files: FilesConfig,
    pub federation: FederationConfig,
    pub database: DbConfig,
    pub jwt: JWTConfig,
    pub mail: MailConfig,

    #[serde(default)]
    pub sfu: SfuConfig,

    #[serde(default)]
    pub relay: RelayConfig,
    #[serde(default)]
    pub media: crate::sfu::media::config::Config,
}

// Config struct holds to data from the `[config]` section.
#[derive(Deserialize, Clone, Debug)]
pub struct ServerConfig {
    pub host: String,
    pub port: u16,
    pub tls: TlsConfig,
}

#[derive(Deserialize, Clone, Debug)]
pub struct TlsConfig {
    pub enabled: bool,
    cert: String,
    key: String,
}

impl ServerConfig {
    fn url(self) -> String {
        format!(
            "{}://localhost:8080",
            if self.tls.enabled { "https" } else { "http" }
        )
    }
}

pub async fn start(
    cfg: ConfigFile,
    sfu_addr: Addr<Sfu>,
    pool: Pool<ConnectionManager<PgConnection>>,
    relay_state: RelayState,
    ephemeral_state: EphemeralState,
) -> ServerResult<Server> {
    // create static file dir if not exists
    let htdocs = cfg.files.htdocs.as_str();
    ensure_static_dir(htdocs)?;
    ensure_static_dir(&format!("{htdocs}/avatar"))?;
    ensure_static_dir(&format!("{htdocs}/banner"))?;
    ensure_static_dir(&format!("{htdocs}/thumbnail"))?;
    ensure_static_dir(relay_state.media.storage_directory())?;

    let federation_identity = if cfg.federation.enable {
        Some(
            crate::models::federation::actors::LocalActor::load(&pool)?
            .into_federation_config(pool.clone())
            .await
            .map_err(|error| io::Error::other(error.to_string()))?,
        )
    } else {
        None
    };
    let federation_delivery = web::Data::new(match &federation_identity {
        Some(config) => Some(crate::models::federation::outbox::follow::delivery::DeliveryWorker::start(config)
            .await.map_err(|error| io::Error::other(error.to_string()))?),
        None => None,
    });

    let svs = HttpServer::new(move || {
        App::new()
            .app_data(web::Data::new(pool.clone()))
            .app_data(web::Data::new(sfu_addr.clone()))
            .app_data(web::Data::new(relay_state.clone()))
            .app_data(web::Data::new(ephemeral_state.clone()))
            .app_data(web::Data::new(cfg.federation.clone()))
            .app_data(web::Data::new(federation_identity.clone()))
            .app_data(federation_delivery.clone())
            .app_data(web::Data::new(cfg.jwt.clone()))
            .app_data(web::Data::new(cfg.mail.clone()))
            .app_data(web::Data::new(cfg.files.clone()))
            .configure(api::config_services)
            .service(actix_files::Files::new("/static", &cfg.files.htdocs).use_last_modified(true))
            .wrap(crate::middleware::req::LoggingMiddleware)
    });

    let url = cfg.server.clone().url();
    let server = if cfg.server.tls.enabled {
        let mut builder = SslAcceptor::mozilla_intermediate(SslMethod::tls())?;
        builder.set_private_key_file(cfg.server.tls.key, SslFiletype::PEM)?;
        builder.set_certificate_chain_file(cfg.server.tls.cert)?;
        svs.bind_openssl((cfg.server.host, cfg.server.port), builder)?
            .run()
    } else {
        svs.bind((cfg.server.host.clone(), cfg.server.port))?.run()
    };

    log::info!("web server start listening on: {}", url);

    Ok(server)
}

fn ensure_static_dir(path: impl AsRef<std::path::Path>) -> io::Result<()> {
    let path = path.as_ref();
    fs::create_dir_all(path).map_err(|err| {
        io::Error::new(
            err.kind(),
            format!("failed to create storage directory `{}`: {err}", path.display()),
        )
    })
}
