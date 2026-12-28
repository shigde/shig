use crate::{
    db::federation::inbox::follow::insert::insert_pending,
    models::federation::{context::FederationContext, actors::RemoteActor},
    models::error::ApiError,
};
use activitypub_federation::{
    config::Data,
    fetch::object_id::ObjectId,
    protocol::verification::verify_urls_match,
    traits::{ActivityHandler, Object},
};
use activitystreams_kinds::activity::FollowType;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Follow {
    pub id: Url,
    pub actor: ObjectId<RemoteActor>,
    pub object: Url,
    #[serde(rename = "type")]
    pub _kind: FollowType,
}

#[async_trait::async_trait]
impl ActivityHandler for Follow {
    type DataType = FederationContext;
    type Error = ApiError;
    fn id(&self) -> &Url {
        &self.id
    }
    fn actor(&self) -> &Url {
        self.actor.inner()
    }

    async fn verify(&self, data: &Data<Self::DataType>) -> Result<(), Self::Error> {
        verify_urls_match(&self.object, &data.local.id)?;
        Ok(())
    }

    async fn receive(self, data: &Data<Self::DataType>) -> Result<(), Self::Error> {
        // Defensive semantic check even when called outside receive_activity.
        self.verify(data).await?;
        let actor = RemoteActor::read_from_id(self.actor.inner().clone(), data)
            .await?
            .ok_or_else(|| ApiError::NotFound {
                error_message: "Verified remote actor not found".into(),
            })?;
        let follower = actor.database_id();
        let target = data.local.actor_id;
        let pool = data.pool.clone();
        actix_web::web::block(move || {
            let mut conn = pool.get()?;
            insert_pending(
                &mut conn,
                self.id.as_str(),
                follower,
                target,
            )
        })
        .await
        .map_err(|_| ApiError::InternalServerError {
            error_message: "Follow persistence failed".into(),
        })??;
        Ok(())
    }
}
