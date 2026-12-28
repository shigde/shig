use super::FollowRequestStatus;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowDecision {
    Accept,
    Reject,
}

impl FollowDecision {
    pub fn status(self) -> FollowRequestStatus {
        match self {
            Self::Accept => FollowRequestStatus::Accepted,
            Self::Reject => FollowRequestStatus::Rejected,
        }
    }
}
