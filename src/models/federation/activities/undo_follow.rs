use super::follow::Follow;
use crate::models::{
    error::ApiError,
    federation::{actors::RemoteActor, context::FederationContext},
};
use activitypub_federation::{
    config::Data,
    fetch::object_id::ObjectId,
    traits::{ActivityHandler, Object},
};
use activitystreams_kinds::activity::UndoType;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UndoFollow {
    pub id: Url,
    pub actor: ObjectId<RemoteActor>,
    pub object: Follow,
    #[serde(rename = "type")]
    pub kind: UndoType,
}

#[async_trait::async_trait]
impl ActivityHandler for UndoFollow {
    type DataType = FederationContext;
    type Error = ApiError;

    fn id(&self) -> &Url {
        &self.id
    }
    fn actor(&self) -> &Url {
        self.actor.inner()
    }

    async fn verify(&self, data: &Data<FederationContext>) -> Result<(), ApiError> {
        if self.actor.inner() != self.object.actor.inner()
            || self.object.object != data.local.id
            || self.object.id.origin() != self.actor.inner().origin()
        {
            return Err(ApiError::BadRequest {
                error_message: "Undo does not match the original Follow.".into(),
            });
        }
        Ok(())
    }

    async fn receive(self, data: &Data<FederationContext>) -> Result<(), ApiError> {
        self.verify(data).await?;
        let remote = RemoteActor::read_from_id(self.actor.inner().clone(), data)
            .await?
            .filter(RemoteActor::is_application);
        let Some(remote) = remote else {
            return Err(crate::api::admin::federation::search::instance_follow_required());
        };
        let pool = data.pool.clone();
        let target = data.local.actor_id;
        actix_web::web::block(move || -> crate::db::error::DbResult<()> {
            let mut conn = pool.get()?;
            crate::db::federation::inbox::follow::delete::undo_verified(
                &mut conn,
                self.object.id.as_str(),
                remote.database_id(),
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
