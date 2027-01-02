use super::{remote_actor_document::RemoteActorDocument, ActorKind};
use crate::{
    db::{actors::{upsert, Actor as ActorRecord, ActorType}, error::DbErrorKind},
    models::federation::context::FederationContext,
    models::error::ApiError,
};
use activitypub_federation::{
    config::Data,
    fetch::object_id::ObjectId,
    protocol::verification::{verify_domains_match, verify_is_remote_object, verify_urls_match},
    traits::{Actor, Object},
};
use chrono::{DateTime, Utc};
use url::Url;

/// Validated public metadata from the existing Actor table. No remote private keys.
#[derive(Debug)]
pub struct RemoteActor {
    record: ActorRecord,
    id: Url,
    inbox: Url,
    shared_inbox: Option<Url>,
}

fn invalid() -> ApiError {
    ApiError::BadRequest {
        error_message: "Invalid remote actor".into(),
    }
}

impl RemoteActor {
    pub fn database_id(&self) -> i32 {
        self.record.id
    }

    pub fn is_application(&self) -> bool {
        self.record.actor_type == ActorType::Application.val()
    }

    fn from_record(record: ActorRecord) -> Result<Self, ApiError> {
        if record.private_key.is_some()
            || record.public_key.as_ref().is_none_or(|key| key.is_empty())
        {
            return Err(invalid());
        }
        Ok(Self {
            id: Url::parse(&record.actor_iri).map_err(|_| invalid())?,
            inbox: Url::parse(record.inbox_iri.as_deref().ok_or_else(invalid)?)
                .map_err(|_| invalid())?,
            shared_inbox: record
                .shared_inbox_iri
                .as_deref()
                .map(Url::parse)
                .transpose()
                .map_err(|_| invalid())?,
            record,
        })
    }
}

#[async_trait::async_trait]
impl Object for RemoteActor {
    type DataType = FederationContext;
    type Kind = RemoteActorDocument;
    type Error = ApiError;

    fn last_refreshed_at(&self) -> Option<DateTime<Utc>> {
        Some(self.record.updated_at.and_utc())
    }

    async fn read_from_id(
        id: Url,
        data: &Data<Self::DataType>,
    ) -> Result<Option<Self>, Self::Error> {
        verify_is_remote_object(&ObjectId::<Self>::from(id.clone()), data)?;
        let pool = data.pool.clone();
        let record = actix_web::web::block(move || {
            let mut conn = pool.get()?;
            match crate::db::actors::read::find_actor_by_actor_iri(&mut conn, id.as_str()) {
                Ok(actor) => Ok(Some(actor)),
                Err(error) if matches!(error.kind(), DbErrorKind::NotFound) => Ok(None),
                Err(error) => Err(error),
            }
        })
        .await
        .map_err(|_| ApiError::InternalServerError {
            error_message: "Actor lookup failed".into(),
        })??;
        record.map(Self::from_record).transpose()
    }

    async fn into_json(self, _data: &Data<Self::DataType>) -> Result<Self::Kind, Self::Error> {
        Err(ApiError::Forbidden {
            error_message: "Remote actors are not served by this instance".into(),
        })
    }

    async fn verify(
        json: &Self::Kind,
        expected: &Url,
        data: &Data<Self::DataType>,
    ) -> Result<(), Self::Error> {
        if matches!(json.kind, ActorKind::Unknown(_)) {
            return Err(ApiError::BadRequest {
                error_message: "Unsupported remote actor type".into(),
            });
        }
        verify_is_remote_object(&json.id, data)?;
        verify_domains_match(json.id.inner(), expected)?;
        verify_urls_match(&json.public_key.owner, json.id.inner())?;
        let urls = [
            Some(json.id.inner()),
            Some(&json.inbox),
            json.outbox.as_ref(),
            json.followers.as_ref(),
            json.following.as_ref(),
            json.shared_inbox(),
        ];
        if json.preferred_username.chars().count() > 255
            || json.public_key.public_key_pem.is_empty()
            || json.public_key.public_key_pem.chars().count() > 5000
            || urls.into_iter().flatten().any(|url| {
                !matches!(url.scheme(), "http" | "https")
                    || !url.has_host()
                    || url.as_str().chars().count() > 2000
            })
        {
            return Err(invalid());
        }
        Ok(())
    }

    async fn from_json(json: Self::Kind, data: &Data<Self::DataType>) -> Result<Self, Self::Error> {
        Self::verify(&json, json.id.inner(), data).await?;
        let pool = data.pool.clone();
        let record = actix_web::web::block(move || {
            let mut conn = pool.get()?;
            upsert::upsert_remote_actor(&mut conn, &json)
        })
        .await
        .map_err(|_| ApiError::InternalServerError {
            error_message: "Actor persistence failed".into(),
        })??;
        Self::from_record(record)
    }

    async fn delete(self, _data: &Data<Self::DataType>) -> Result<(), Self::Error> {
        Err(ApiError::Forbidden {
            error_message: "Actor deletion is not supported by this inbox".into(),
        })
    }
}

impl Actor for RemoteActor {
    fn id(&self) -> Url {
        self.id.clone()
    }
    fn public_key_pem(&self) -> &str {
        self.record
            .public_key
            .as_deref()
            .expect("validated public key")
    }
    fn private_key_pem(&self) -> Option<String> {
        None
    }
    fn inbox(&self) -> Url {
        self.inbox.clone()
    }
    fn shared_inbox(&self) -> Option<Url> {
        self.shared_inbox.clone()
    }
}
