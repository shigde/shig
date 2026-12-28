use super::{FollowRequestActor, FollowRequestStatus};
use chrono::{DateTime, Utc};
use serde::Serialize;
use url::Url;

#[derive(Debug, Serialize)]
pub struct FollowRequest {
    pub id: i64,
    pub activity_id: Url,
    pub follower: FollowRequestActor,
    pub target_actor_id: Url,
    pub status: FollowRequestStatus,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    pub decided_by_user_id: Option<i32>,
    pub delivery: Option<crate::models::federation::outbox::follow::responses::FollowResponseDelivery>,
}
