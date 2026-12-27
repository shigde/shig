use activitystreams_kinds::actor::{
    ApplicationType, GroupType, OrganizationType, PersonType, ServiceType,
};
use serde::{de::Error, Deserialize, Deserializer, Serialize};

/// A remote actor can use any of the standard ActivityStreams actor types.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ActorKind {
    Application(ApplicationType),
    Group(GroupType),
    Organization(OrganizationType),
    Person(PersonType),
    Service(ServiceType),
    Unknown(Vec<String>),
}

impl<'de> Deserialize<'de> for ActorKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Types {
            Single(String),
            List(Vec<String>),
        }

        let types = match Types::deserialize(deserializer)? {
            Types::Single(value) => vec![value],
            Types::List(values) => values,
        };
        if types.is_empty() || types.iter().any(|value| value.trim().is_empty()) {
            return Err(D::Error::custom("Actor type must contain a non-empty type name"));
        }
        let mut known = None;
        for value in &types {
            let kind = match value.as_str() {
                "Application" => Self::Application(ApplicationType::Application),
                "Group" => Self::Group(GroupType::Group),
                "Organization" => Self::Organization(OrganizationType::Organization),
                "Person" => Self::Person(PersonType::Person),
                "Service" => Self::Service(ServiceType::Service),
                _ => continue,
            };
            if known.as_ref().is_some_and(|previous| previous != &kind) {
                return Err(D::Error::custom("Actor has multiple distinct supported types"));
            }
            known = Some(kind);
        }
        Ok(known.unwrap_or(Self::Unknown(types)))
    }
}

#[cfg(test)]
mod tests {
    use super::ActorKind;
    use serde_json::{json, Value};

    const KNOWN: [&str; 5] = ["Application", "Group", "Organization", "Person", "Service"];

    #[test]
    fn actor_types_accept_one_distinct_known_type_regardless_of_order_or_duplicates() {
        for name in KNOWN {
            let expected: ActorKind = serde_json::from_value(json!(name)).unwrap();
            for input in [
                json!([name]),
                json!([name, name]),
                json!(["https://example.org/CustomActor", name]),
                json!([name, "https://example.org/CustomActor", name]),
            ] {
                let kind: ActorKind = serde_json::from_value(input).unwrap();
                assert_eq!(kind, expected);
                assert_eq!(serde_json::to_value(kind).unwrap(), json!(name));
            }
        }
    }

    #[test]
    fn actor_types_reject_every_pair_of_distinct_known_types() {
        for first in KNOWN {
            for second in KNOWN {
                if first != second {
                    assert!(serde_json::from_value::<ActorKind>(json!([
                        first, "https://example.org/CustomActor", second
                    ])).is_err());
                }
            }
        }
    }

    #[test]
    fn actor_types_classify_unknown_names_without_guessing_a_known_type() {
        for names in [vec!["CustomActor"], vec!["person", "https://example.org/Person"]] {
            let values: Vec<String> = names.into_iter().map(String::from).collect();
            let kind: ActorKind = serde_json::from_value(json!(values)).unwrap();
            assert_eq!(kind, ActorKind::Unknown(values.clone()));
            assert_eq!(serde_json::to_value(kind).unwrap(), json!(values));
        }
        assert_eq!(
            serde_json::from_value::<ActorKind>(json!("CustomActor")).unwrap(),
            ActorKind::Unknown(vec!["CustomActor".into()])
        );
    }

    #[test]
    fn actor_types_reject_empty_and_malformed_values() {
        for value in [json!([]), json!(""), json!(["Person", " "]), Value::Null,
            json!(42), json!(["Person", 42]), json!([["Person"]]), json!({"type":"Person"})] {
            assert!(serde_json::from_value::<ActorKind>(value).is_err());
        }
    }
}
