use crate::db::error::{DbError, DbErrorKind};
use crate::files::error::{FileError, FileErrorKind};
use crate::models::http::response::Body;
use crate::models::http::{MESSAGE_INTERNAL_SERVER_ERROR, MESSAGE_NOT_FOUND};
use crate::sfu::error::{LobbyError, PeerError, SfuError};
use actix_web::{
    error,
    http::{header::ContentType, StatusCode},
    HttpResponse, ResponseError,
};
use derive_more::{Display, Error};
use serde::de::StdError;

#[derive(Debug, Display, Error)]
pub enum ApiError {
    #[display(fmt = "{error_message}")]
    #[allow(dead_code)]
    Unauthorized { error_message: String },

    #[allow(dead_code)]
    #[display(fmt = "{error_message}")]
    Forbidden { error_message: String },

    #[display(fmt = "{error_message}")]
    Conflict { error_message: String },

    #[display(fmt = "{error_message}")]
    InternalServerError { error_message: String },

    #[allow(dead_code)]
    #[display(fmt = "{error_message}")]
    BadRequest { error_message: String },

    #[display(fmt = "{error_message}")]
    NotFound { error_message: String },

    #[display(fmt = "{error_message}")]
    NotAcceptable { error_message: String },

    #[display(fmt = "{error_message}")]
    ServiceUnavailable { error_message: String },
}

impl ApiError {
    pub fn is_message(&self, message: &str) -> bool {
        self.to_string().ends_with(message)
    }

    pub fn is_status_code(&self, status_code: StatusCode) -> bool {
        self.status_code() == status_code
    }
}

impl error::ResponseError for ApiError {
    fn status_code(&self) -> StatusCode {
        match *self {
            ApiError::Unauthorized { .. } => StatusCode::UNAUTHORIZED,
            ApiError::InternalServerError { .. } => StatusCode::INTERNAL_SERVER_ERROR,
            ApiError::BadRequest { .. } => StatusCode::BAD_REQUEST,
            ApiError::NotFound { .. } => StatusCode::NOT_FOUND,
            ApiError::Forbidden { .. } => StatusCode::FORBIDDEN,
            ApiError::Conflict { .. } => StatusCode::CONFLICT,
            ApiError::NotAcceptable { .. } => StatusCode::NOT_ACCEPTABLE,
            ApiError::ServiceUnavailable { .. } => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
    fn error_response(&self) -> HttpResponse {
        HttpResponse::build(self.status_code())
            .insert_header(ContentType::json())
            .json(Body::new(&self.to_string(), String::from("")))
    }
}

impl From<SfuError> for ApiError {
    fn from(error: SfuError) -> Self {
        match error {
            SfuError::LobbyError(LobbyError::HostAbsent) => ApiError::Conflict {
                error_message: "Waiting for host".to_owned(),
            },
            SfuError::LobbyError(LobbyError::Closing) => ApiError::Conflict {
                error_message: "Lobby is closing".to_owned(),
            },
            SfuError::LobbyAlreadyStarted() => ApiError::Conflict {
                error_message: "Lobby is already started".to_owned(),
            },
            SfuError::LobbyNotExists()
            | SfuError::LobbyError(LobbyError::PeerNotExists(_))
            | SfuError::LobbyError(LobbyError::PeerInternalError(PeerError::SubscribeNotAllowed)) => {
                ApiError::NotFound {
                    error_message: "Lobby peer does not exist".to_owned(),
                }
            }
            SfuError::LobbyError(LobbyError::PeerAlreadyExists(_))
            | SfuError::LobbyError(LobbyError::PeerInternalError(PeerError::PeerAlreadyStarted()))
            | SfuError::LobbyError(LobbyError::PeerInternalError(
                PeerError::MissingSubscribeEndpoint(),
            )) => ApiError::Conflict {
                error_message: "Peer already has an incompatible endpoint state".to_owned(),
            },
            SfuError::LobbyMailboxError(_) | SfuError::LobbyError(LobbyError::MailboxError(_)) => {
                ApiError::ServiceUnavailable {
                    error_message: "SFU is unavailable".to_owned(),
                }
            }
            SfuError::LobbyError(LobbyError::PersistenceError(_))
            | SfuError::LobbyError(LobbyError::PeerInternalError(PeerError::InternalRtc(_)))
            | SfuError::LobbyError(LobbyError::StreamingError(_)) => {
                ApiError::InternalServerError {
                    error_message: MESSAGE_INTERNAL_SERVER_ERROR.to_owned(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ApiError;
    use crate::sfu::error::{LobbyError, SfuError};
    use crate::sfu::peer::PeerId;
    use actix_web::http::StatusCode;

    #[test]
    fn maps_existing_peer_to_conflict() {
        let error = ApiError::from(SfuError::LobbyError(LobbyError::PeerAlreadyExists(
            PeerId::new("peer"),
        )));

        assert!(error.is_status_code(StatusCode::CONFLICT));
    }

    #[test]
    fn maps_missing_lobby_to_not_found() {
        let error = ApiError::from(SfuError::LobbyNotExists());

        assert!(error.is_status_code(StatusCode::NOT_FOUND));
    }

    #[test]
    fn maps_lobby_persistence_failure_to_internal_server_error() {
        let error = ApiError::from(SfuError::LobbyError(LobbyError::PersistenceError(
            "database write failed".to_owned(),
        )));

        assert!(error.is_status_code(StatusCode::INTERNAL_SERVER_ERROR));
    }

    #[test]
    fn host_absence_has_a_distinct_retryable_response() {
        let error = ApiError::from(SfuError::LobbyError(LobbyError::HostAbsent));
        assert!(error.is_status_code(StatusCode::CONFLICT));
        assert_eq!(error.to_string(), "Waiting for host");
    }
}

impl From<DbError> for ApiError {
    fn from(e: DbError) -> Self {
        match e.kind() {
            DbErrorKind::NotFound => {
                log::warn!("From api: {}", e);
                ApiError::NotFound {
                    error_message: MESSAGE_NOT_FOUND.to_string(),
                }
            }
            DbErrorKind::AlreadyExists => {
                log::warn!("From api: {}", e);
                ApiError::Conflict {
                    error_message: e.to_string(),
                }
            }
            _ => {
                log::error!("From api: {}", e);
                ApiError::InternalServerError {
                    error_message: MESSAGE_INTERNAL_SERVER_ERROR.to_string(),
                }
            }
        }
    }
}

impl From<diesel::r2d2::PoolError> for ApiError {
    fn from(e: diesel::r2d2::PoolError) -> Self {
        log::error!("From api: {}", e);
        ApiError::InternalServerError {
            error_message: MESSAGE_INTERNAL_SERVER_ERROR.to_string(),
        }
    }
}

impl From<Box<dyn StdError + Send + Sync>> for ApiError {
    fn from(e: Box<dyn StdError + Send + Sync>) -> Self {
        if e.to_string().contains("Record not found") {
            log::info!("From api: {}", e);
            return ApiError::NotFound {
                error_message: MESSAGE_NOT_FOUND.to_string(),
            };
        }
        log::error!("From api: {}", e);
        ApiError::InternalServerError {
            error_message: MESSAGE_INTERNAL_SERVER_ERROR.to_string(),
        }
    }
}

impl From<Box<dyn StdError>> for ApiError {
    fn from(e: Box<dyn StdError>) -> Self {
        log::info!("From api: {}", e);
        if e.to_string().contains("Record not found") {
            return ApiError::NotFound {
                error_message: MESSAGE_NOT_FOUND.to_string(),
            };
        }
        log::error!("From api: {}", e);
        ApiError::InternalServerError {
            error_message: MESSAGE_INTERNAL_SERVER_ERROR.to_string(),
        }
    }
}

impl From<FileError> for ApiError {
    fn from(e: FileError) -> Self {
        match e.kind {
            FileErrorKind::BadArgument => {
                log::warn!("From api: {}", e.details);
                ApiError::BadRequest {
                    error_message: e.details.to_string(),
                }
            }
            _ => {
                log::error!("From api: {}", e.details);
                ApiError::InternalServerError {
                    error_message: MESSAGE_INTERNAL_SERVER_ERROR.to_string(),
                }
            }
        }
    }
}

// This Error occurs when a modle do a transaction
impl From<diesel::result::Error> for ApiError {
    fn from(e: diesel::result::Error) -> Self {
        log::error!("From api: {e}");
        ApiError::InternalServerError {
            error_message: MESSAGE_INTERNAL_SERVER_ERROR.to_string(),
        }
    }
}

impl From<activitypub_federation::error::Error> for ApiError {
    fn from(error: activitypub_federation::error::Error) -> Self {
        use activitypub_federation::error::Error;
        match error {
            Error::ActivitySignatureInvalid | Error::ActivityBodyDigestInvalid =>
                Self::Unauthorized { error_message: "Invalid federation signature or digest".into() },
            _ => Self::BadRequest { error_message: "Invalid federation activity or actor".into() },
        }
    }
}
