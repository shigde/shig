use super::{endpoints::Endpoints, LocalInstance};
use activitypub_federation::{fetch::object_id::ObjectId, protocol::public_key::PublicKey};
use activitystreams_kinds::actor::ApplicationType;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceActor {
    pub id: ObjectId<LocalInstance>,
    #[serde(rename = "type")]
    pub(super) kind: ApplicationType,
    pub preferred_username: String,
    pub inbox: Url,
    pub outbox: Url,
    pub followers: Url,
    pub following: Url,
    pub(super) endpoints: Endpoints,
    pub(super) public_key: PublicKey,
}
