use super::{follow::Follow, follow_response::FollowResponseKind};
use crate::{
    db::federation::following,
    models::{error::ApiError, federation::context::FederationContext},
};
use activitypub_federation::{config::Data, traits::ActivityHandler};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
enum FollowReference {
    Id(Url),
    Activity(Follow),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct IncomingFollowDecision {
    id: Url,
    actor: Url,
    #[serde(rename = "type")]
    kind: FollowResponseKind,
    object: FollowReference,
}

#[async_trait::async_trait]
impl ActivityHandler for IncomingFollowDecision {
    type DataType = FederationContext;
    type Error = ApiError;

    fn id(&self) -> &Url {
        &self.id
    }
    fn actor(&self) -> &Url {
        &self.actor
    }

    async fn verify(&self, data: &Data<FederationContext>) -> Result<(), ApiError> {
        if let FollowReference::Activity(follow) = &self.object {
            if follow.actor.inner() != &data.local.id || follow.object != self.actor {
                return Err(ApiError::BadRequest {
                    error_message: "Follow decision does not match the parties".into(),
                });
            }
        }
        Ok(())
    }

    async fn receive(self, data: &Data<FederationContext>) -> Result<(), ApiError> {
        self.verify(data).await?;
        let activity = match self.object {
            FollowReference::Activity(follow) => follow.id,
            FollowReference::Id(id) => id,
        };
        let pool = data.pool.clone();
        let local = data.local.actor_id;
        let accepted = matches!(self.kind, FollowResponseKind::Accept(_));
        actix_web::web::block(move || {
            let mut conn = pool.get()?;
            following::update::decide(
                &mut conn,
                local,
                activity.as_str(),
                self.actor.as_str(),
                accepted,
            )
        })
        .await
        .map_err(|_| ApiError::InternalServerError {
            error_message: "Follow decision persistence failed".into(),
        })??;
        Ok(())
    }
}
