use super::{remote_actor::RemoteActor, endpoints::RemoteEndpoints, ActorKind};
use activitypub_federation::{fetch::object_id::ObjectId, protocol::public_key::PublicKey};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemoteActorDocument {
    pub id: ObjectId<RemoteActor>,
    #[serde(rename = "type")]
    pub kind: ActorKind,
    pub preferred_username: String,
    pub inbox: Url,
    pub outbox: Option<Url>,
    pub followers: Option<Url>,
    pub following: Option<Url>,
    pub public_key: PublicKey,
    pub endpoints: Option<RemoteEndpoints>,
}

impl RemoteActorDocument {
    pub fn shared_inbox(&self) -> Option<&Url> {
        self.endpoints
            .as_ref()
            .and_then(|e| e.shared_inbox.as_ref())
    }
}
