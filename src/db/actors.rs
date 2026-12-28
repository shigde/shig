pub mod create;
pub mod upsert;
pub mod read;
pub mod delete;

use chrono::NaiveDateTime;
use diesel::prelude::*;
use diesel::QueryId;

#[derive(Queryable, QueryableByName, QueryId, Identifiable, Selectable, Debug, PartialEq)]
#[diesel(check_for_backend(diesel::pg::Pg))]
#[diesel(table_name = crate::db::schema::actors)]
pub struct Actor {
    pub id: i32,
    pub preferred_username: String,
    pub actor_type: String,
    pub actor_iri: String,
    pub public_key: Option<String>,
    pub private_key: Option<String>,
    pub following_iri: Option<String>,
    pub followers_iri: Option<String>,
    pub inbox_iri: Option<String>,
    pub outbox_iri: Option<String>,
    pub shared_inbox_iri: Option<String>,
    pub instance_id: Option<i32>,
    pub remote_created_at: Option<NaiveDateTime>,
    pub created_at: NaiveDateTime,
    pub updated_at: NaiveDateTime,
}

pub enum ActorType {
    Person,
    Group,
    Application,
    Service,
    Organization,
}

impl TryFrom<&str> for ActorType {
    type Error = crate::db::error::DbError;

    fn try_from(value: &str) -> Result<Self, Self::Error> {
        match value {
            "Person" => Ok(Self::Person),
            "Group" => Ok(Self::Group),
            "Application" => Ok(Self::Application),
            "Service" => Ok(Self::Service),
            "Organization" => Ok(Self::Organization),
            _ => Err(Self::Error::from("Unsupported stored actor type")),
        }
    }
}

impl From<ActorType> for crate::models::federation::actors::ActorKind {
    fn from(value: ActorType) -> Self {
        use activitystreams_kinds::actor::{
            ApplicationType, GroupType, OrganizationType, PersonType, ServiceType,
        };
        match value {
            ActorType::Application => Self::Application(ApplicationType::Application),
            ActorType::Group => Self::Group(GroupType::Group),
            ActorType::Organization => Self::Organization(OrganizationType::Organization),
            ActorType::Person => Self::Person(PersonType::Person),
            ActorType::Service => Self::Service(ServiceType::Service),
        }
    }
}

impl TryFrom<&crate::models::federation::actors::ActorKind> for ActorType {
    type Error = &'static str;

    fn try_from(kind: &crate::models::federation::actors::ActorKind) -> Result<Self, Self::Error> {
        use crate::models::federation::actors::ActorKind;
        Ok(match kind {
            ActorKind::Application(_) => Self::Application,
            ActorKind::Group(_) => Self::Group,
            ActorKind::Organization(_) => Self::Organization,
            ActorKind::Person(_) => Self::Person,
            ActorKind::Service(_) => Self::Service,
            ActorKind::Unknown(_) => return Err("Unsupported remote actor type"),
        })
    }
}

impl ActorType {
    pub fn val(&self) -> &str {
        match self {
            Self::Person => "Person",
            Self::Group => "Group",
            Self::Application => "Application",
            Self::Service => "Service",
            Self::Organization => "Organization",
        }

    }
}

#[cfg(test)]
mod tests {
    use super::ActorType;
    use crate::models::federation::actors::ActorKind;

    #[test]
    fn protocol_actor_types_keep_their_wire_and_database_values() {
        for value in ["Application", "Group", "Organization", "Person", "Service"] {
            let json = serde_json::Value::String(value.into());
            let kind: ActorKind = serde_json::from_value(json.clone()).unwrap();
            assert_eq!(serde_json::to_value(&kind).unwrap(), json);
            assert_eq!(ActorType::try_from(&kind).unwrap().val(), value);
            let stored = ActorType::try_from(value).unwrap();
            let restored: ActorKind = stored.into();
            assert_eq!(restored, kind);
        }
        let unknown: ActorKind = serde_json::from_value(serde_json::json!("CustomActor")).unwrap();
        assert!(ActorType::try_from(&unknown).is_err());
    }
}
