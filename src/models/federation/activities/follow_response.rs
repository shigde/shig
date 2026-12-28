use super::follow::Follow;
use crate::models::{
    error::ApiError,
    federation::{context::FederationContext, inbox::follow::FollowDecision},
};
use activitypub_federation::{config::Data, traits::ActivityHandler};
use activitystreams_kinds::activity::{AcceptType, RejectType};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum FollowResponseKind {
    Accept(AcceptType),
    Reject(RejectType),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct FollowResponse {
    pub id: Url,
    pub actor: Url,
    #[serde(rename = "type")]
    pub kind: FollowResponseKind,
    pub to: Vec<Url>,
    pub object: Follow,
}

impl FollowResponse {
    pub fn new(id: Url, actor: Url, decision: FollowDecision, object: Follow) -> Self {
        Self {
            id,
            actor,
            kind: match decision {
                FollowDecision::Accept => FollowResponseKind::Accept(AcceptType::Accept),
                FollowDecision::Reject => FollowResponseKind::Reject(RejectType::Reject),
            },
            to: vec![object.actor.inner().clone()],
            object,
        }
    }
}

#[async_trait::async_trait]
impl ActivityHandler for FollowResponse {
    type DataType = FederationContext;
    type Error = ApiError;

    fn id(&self) -> &Url {
        &self.id
    }
    fn actor(&self) -> &Url {
        &self.actor
    }

    async fn verify(&self, data: &Data<FederationContext>) -> Result<(), ApiError> {
        if self.actor != data.local.id
            || self.object.object != data.local.id
            || self.id.origin() != data.local.id.origin()
            || self.to != [self.object.actor.inner().clone()]
        {
            return Err(ApiError::BadRequest {
                error_message: "Invalid outgoing Follow response".into(),
            });
        }
        Ok(())
    }

    async fn receive(self, _: &Data<FederationContext>) -> Result<(), ApiError> {
        Err(ApiError::Forbidden {
            error_message: "Follow responses are outgoing only".into(),
        })
    }
}
