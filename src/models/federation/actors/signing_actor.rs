use super::{InstanceActor, LocalActor};
use crate::{
    db::{
        actors::{read::find_actor_by_id, Actor as ActorRecord},
        error::{DbError, DbResult},
    },
    models::federation::context::FederationContext,
};
use activitypub_federation::{
    config::Data,
    traits::{Actor, Object},
};
use diesel::PgConnection;
use url::Url;

/// Ephemeral signing view over the saved home actor. Never serialized or stored in an outbox.
pub struct SigningActor {
    local: LocalActor,
    private_key: String,
}

impl std::fmt::Debug for SigningActor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SigningActor")
            .field("id", &self.local.id)
            .finish_non_exhaustive()
    }
}

impl SigningActor {
    pub fn load(conn: &mut PgConnection, local: &LocalActor) -> DbResult<Self> {
        Self::from_record(local.clone(), find_actor_by_id(conn, local.actor_id)?)
    }

    pub(crate) fn from_record(local: LocalActor, record: ActorRecord) -> DbResult<Self> {
        if record.id != local.actor_id
            || record.actor_type != "Application"
            || record.actor_iri != local.id.as_str()
            || record.public_key.as_deref() != Some(local.public_key_pem())
        {
            return Err(DbError::from("Invalid local signing actor association"));
        }
        let private_key = record
            .private_key
            .ok_or_else(|| DbError::from("Home actor has no signing key"))?;
        let key = openssl::pkey::PKey::private_key_from_pem(private_key.as_bytes())
            .map_err(|_| DbError::from("Invalid home actor signing key"))?;
        let public = openssl::pkey::PKey::public_key_from_pem(local.public_key_pem().as_bytes())
            .map_err(|_| DbError::from("Invalid home actor public key"))?;
        if !key.public_eq(&public) {
            return Err(DbError::from("Home actor key pair does not match"));
        }
        Ok(Self { local, private_key })
    }
}

#[async_trait::async_trait]
impl Object for SigningActor {
    type DataType = FederationContext;
    type Kind = InstanceActor;
    type Error = anyhow::Error;
    async fn read_from_id(_: Url, _: &Data<FederationContext>) -> anyhow::Result<Option<Self>> {
        Ok(None)
    }
    async fn into_json(self, data: &Data<FederationContext>) -> anyhow::Result<InstanceActor> {
        self.local.into_json(data).await
    }
    async fn verify(
        json: &InstanceActor,
        expected: &Url,
        data: &Data<FederationContext>,
    ) -> anyhow::Result<()> {
        LocalActor::verify(json, expected, data).await
    }
    async fn from_json(_: InstanceActor, _: &Data<FederationContext>) -> anyhow::Result<Self> {
        anyhow::bail!("Signing actors cannot be imported")
    }
}

impl Actor for SigningActor {
    fn id(&self) -> Url {
        self.local.id.clone()
    }
    fn public_key_pem(&self) -> &str {
        self.local.public_key_pem()
    }
    fn private_key_pem(&self) -> Option<String> {
        Some(self.private_key.clone())
    }
    fn inbox(&self) -> Url {
        self.local.inbox.clone()
    }
}

#[cfg(test)]
mod tests;
