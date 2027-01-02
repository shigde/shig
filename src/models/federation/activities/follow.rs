use crate::{
    api::admin::federation::search::{instance_follow_required, verify_instance_sender},
    db::federation::inbox::follow::insert::{already_verified, insert_pending},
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
use diesel::Connection;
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
        if !actor.is_application() {
            return Err(instance_follow_required());
        }
        let follower = actor.database_id();
        let target = data.local.actor_id;
        let pool = data.pool.clone();
        let activity = self.id.clone();
        let verified = actix_web::web::block(move || {
            let mut conn = pool.get()?;
            already_verified(&mut conn, activity.as_str(), follower, target)
        }).await.map_err(|_| persistence_error())??;
        if verified {
            return Ok(());
        }
        let verified_inbox = verify_instance_sender(self.actor.inner()).await?;
        let pool = data.pool.clone();
        let saved = actix_web::web::block(move || -> crate::db::error::DbResult<bool> {
            use crate::db::federation::following::actions;
            let mut conn = pool.get()?;
            conn.transaction(|conn| {
                actions::lock(conn, target)?;
                if let Some(domain) = self.actor.inner().domain() {
                    if actions::read::restriction(conn, target, domain)?.blocked {
                        return Ok(false);
                    }
                }
                insert_pending(
                    conn, self.id.as_str(), follower, target, verified_inbox.as_str(),
                )?;
                Ok(true)
            })
        })
        .await
        .map_err(|_| persistence_error())??;
        if !saved {
            return Err(ApiError::Forbidden { error_message: "This instance is blocked.".into() });
        }
        Ok(())
    }
}

fn persistence_error() -> ApiError {
    ApiError::InternalServerError { error_message: "Follow persistence failed".into() }
}
