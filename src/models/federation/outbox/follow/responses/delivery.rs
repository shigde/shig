use super::DeliveryStatus;
use chrono::{DateTime, Utc};
use serde::Serialize;
use url::Url;

#[derive(Debug, Serialize)]
pub struct FollowResponseDelivery {
    pub activity_id: Url,
    pub status: DeliveryStatus,
    pub attempts: i32,
    pub last_http_status: Option<i32>,
    pub next_attempt_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
}
