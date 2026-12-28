use super::{endpoints::Endpoints, InstanceActor};
use crate::db::{
    actors::{read::find_actor_by_id, Actor as ActorRecord},
    error::{DbError, DbErrorKind, DbResult},
    instances::{read::find_home_instance, Instance},
    DbPool,
};
use crate::models::federation::context::FederationContext;
use activitypub_federation::{
    config::{Data, FederationConfig},
    protocol::verification::{verify_domains_match, verify_urls_match},
    traits::{Actor, Object},
};
use activitystreams_kinds::actor::ApplicationType;
use url::Url;

/// Read-only public adapter over the existing home instance and its actor record.
/// Private keys and the legacy instance token are not retained here.
#[derive(Clone, Debug)]
pub struct LocalActor {
    pub(crate) actor_id: i32,
    pub domain: String,
    pub base_url: String,
    pub id: Url,
    pub preferred_username: String,
    pub inbox: Url,
    pub outbox: Url,
    pub followers: Url,
    pub following: Url,
    shared_inbox: Url,
    public_key_pem: String,
}

fn required(value: Option<String>, field: &str) -> DbResult<String> {
    value.filter(|value| !value.is_empty()).ok_or_else(|| {
        DbError::new(
            format!(
                "Home instance actor has no {field}; refusing to generate a replacement identity"
            ),
            DbErrorKind::Internal,
        )
    })
}

fn parse_url(value: &str, field: &str) -> DbResult<Url> {
    Url::parse(value).map_err(|error| {
        DbError::new(
            format!("Invalid home instance actor {field}: {error}"),
            DbErrorKind::Internal,
        )
    })
}

impl LocalActor {
    /// Configure the saved public identity and database pool without enabling outgoing signing.
    pub async fn into_federation_config(
        self,
        pool: DbPool,
    ) -> anyhow::Result<FederationConfig<FederationContext>> {
        Ok(FederationConfig::builder()
            .domain(self.domain.clone())
            .app_data(FederationContext { local: self, pool })
            .build()
            .await?)
    }

    pub fn load(pool: &DbPool) -> DbResult<Self> {
        let mut conn = pool.get()?;
        let instance = find_home_instance(&mut conn)?;
        let actor = find_actor_by_id(&mut conn, instance.actor_id)?;
        Self::from_records(instance, actor)
    }

    pub fn from_records(instance: Instance, actor: ActorRecord) -> DbResult<Self> {
        if !instance.is_home || instance.actor_id != actor.id || actor.actor_type != "Application" {
            return Err(DbError::new(
                "Invalid home instance actor association".into(),
                DbErrorKind::Internal,
            ));
        }
        Ok(Self {
            actor_id: actor.id,
            base_url: instance.get_base_url(),
            domain: instance.domain,
            id: parse_url(&actor.actor_iri, "ID")?,
            preferred_username: actor.preferred_username,
            inbox: parse_url(&required(actor.inbox_iri, "inbox")?, "inbox")?,
            outbox: parse_url(&required(actor.outbox_iri, "outbox")?, "outbox")?,
            followers: parse_url(&required(actor.followers_iri, "followers")?, "followers")?,
            following: parse_url(&required(actor.following_iri, "following")?, "following")?,
            shared_inbox: parse_url(
                &required(actor.shared_inbox_iri, "shared inbox")?,
                "shared inbox",
            )?,
            public_key_pem: required(actor.public_key, "public key")?,
        })
    }

    pub fn account(&self) -> String {
        format!("acct:{}@{}", self.preferred_username, self.domain)
    }
}

#[async_trait::async_trait]
impl Object for LocalActor {
    type DataType = FederationContext;
    type Kind = InstanceActor;
    type Error = anyhow::Error;

    async fn read_from_id(
        id: Url,
        data: &Data<Self::DataType>,
    ) -> Result<Option<Self>, Self::Error> {
        Ok((id == data.local.id).then(|| data.local.clone()))
    }

    async fn into_json(self, _data: &Data<Self::DataType>) -> Result<Self::Kind, Self::Error> {
        let public_key = self.public_key();
        Ok(InstanceActor {
            id: self.id.into(),
            kind: ApplicationType::default(),
            preferred_username: self.preferred_username,
            manually_approves_followers: true,
            inbox: self.inbox,
            outbox: self.outbox,
            followers: self.followers,
            following: self.following,
            endpoints: Endpoints {
                shared_inbox: self.shared_inbox,
            },
            public_key,
        })
    }

    async fn verify(
        json: &Self::Kind,
        expected_domain: &Url,
        data: &Data<Self::DataType>,
    ) -> Result<(), Self::Error> {
        verify_domains_match(json.id.inner(), expected_domain)?;
        verify_urls_match(json.id.inner(), &data.local.id)?;
        verify_urls_match(&json.public_key.owner, json.id.inner())?;
        Ok(())
    }

    async fn from_json(
        _json: Self::Kind,
        _data: &Data<Self::DataType>,
    ) -> Result<Self, Self::Error> {
        anyhow::bail!("Remote actor import is not enabled in the discovery stage")
    }

    async fn delete(self, _data: &Data<Self::DataType>) -> Result<(), Self::Error> {
        anyhow::bail!("The local discovery actor is read-only")
    }
}

impl Actor for LocalActor {
    fn id(&self) -> Url {
        self.id.clone()
    }
    fn public_key_pem(&self) -> &str {
        &self.public_key_pem
    }
    fn private_key_pem(&self) -> Option<String> {
        None
    }
    fn inbox(&self) -> Url {
        self.inbox.clone()
    }
    fn shared_inbox(&self) -> Option<Url> {
        Some(self.shared_inbox.clone())
    }
}
