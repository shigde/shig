use crate::models::federation::actors::ActorKind;
use serde::Serialize;
use url::Url;

#[derive(Debug, Serialize)]
pub struct FollowRequestActor {
    pub id: Url,
    pub preferred_username: String,
    pub actor_type: ActorKind,
    pub domain: String,
}
