use super::*;
use crate::{
    db::instances::Instance,
    util::{iri::IriSet, rsa::KeyPair},
};

impl SigningActor {
    pub(crate) fn test_fixture() -> (LocalActor, ActorRecord) {
        let keys = KeyPair::new().unwrap();
        let now = chrono::Utc::now().naive_utc();
        let iris = IriSet::new("shig", "example.org", true);
        let record = || ActorRecord {
            id: 7,
            preferred_username: "shig".into(),
            actor_type: "Application".into(),
            actor_iri: iris.actor.clone(),
            public_key: Some(keys.public_key.clone()),
            private_key: Some(keys.private_key.clone()),
            following_iri: Some(iris.following.clone()),
            followers_iri: Some(iris.followers.clone()),
            inbox_iri: Some(iris.inbox.clone()),
            outbox_iri: Some(iris.outbox.clone()),
            shared_inbox_iri: Some(iris.shared_inbox.clone()),
            instance_id: None,
            remote_created_at: None,
            created_at: now,
            updated_at: now,
        };
        let local = LocalActor::from_records(
            Instance {
                id: 1,
                actor_id: 7,
                is_home: true,
                domain: "example.org".into(),
                tls: true,
                token: None,
                created_at: now,
                updated_at: now,
            },
            record(),
        )
        .unwrap();
        (local, record())
    }
}

#[test]
fn signing_actor_uses_existing_key_without_exposing_it_in_debug() {
    let (local, record) = SigningActor::test_fixture();
    assert!(local.private_key_pem().is_none());
    let private = record.private_key.clone().unwrap();
    let signer = SigningActor::from_record(local.clone(), record).unwrap();
    assert_eq!(signer.private_key_pem().unwrap(), private);
    assert!(!format!("{signer:?}").contains(&private));
    assert!(!format!("{signer:?}").contains("PRIVATE KEY"));
    let (_, mut record) = SigningActor::test_fixture();
    record.public_key = Some(local.public_key_pem().into());
    assert!(SigningActor::from_record(local, record).is_err());
}
