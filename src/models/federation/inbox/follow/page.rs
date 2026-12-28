use super::FollowRequest;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct FollowRequestPage {
    pub requests: Vec<FollowRequest>,
    pub total: i64,
    pub offset: i64,
    pub limit: i64,
}
