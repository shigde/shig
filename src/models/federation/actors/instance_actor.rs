use super::{endpoints::Endpoints, LocalActor};
use activitypub_federation::{fetch::object_id::ObjectId, protocol::public_key::PublicKey};
use activitystreams_kinds::actor::ApplicationType;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceActor {
    pub id: ObjectId<LocalActor>,
    #[serde(rename = "type")]
    pub(super) kind: ApplicationType,
    pub preferred_username: String,
    pub manually_approves_followers: bool,
    pub inbox: Url,
    pub outbox: Url,
    pub followers: Url,
    pub following: Url,
    pub(super) endpoints: Endpoints,
    pub(super) public_key: PublicKey,
}
