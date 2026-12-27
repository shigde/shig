use crate::db::{
    actors::{Actor, ActorType},
    error::{DbError, DbErrorKind, DbResult},
};
use diesel::{sql_types::Text, PgConnection, RunQueryDsl};

/// Upsert fetched remote metadata into the existing Actor table. Never replace local keys.
pub fn upsert_remote_actor(
    conn: &mut PgConnection,
    document: &crate::models::federation::actors::RemoteActorDocument,
) -> DbResult<Actor> {
    use diesel::OptionalExtension;
    let actor_type = ActorType::try_from(&document.kind)
        .map_err(|error| DbError::new(error.into(), DbErrorKind::Internal))?;
    let saved = diesel::sql_query("INSERT INTO actors
        (preferred_username, actor_type, actor_iri, public_key, inbox_iri, outbox_iri,
         followers_iri, following_iri, shared_inbox_iri, created_at, updated_at)
        VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,timezone('UTC',now()),timezone('UTC',now()))
        ON CONFLICT (actor_iri) DO UPDATE SET
        preferred_username=EXCLUDED.preferred_username, actor_type=EXCLUDED.actor_type,
        public_key=EXCLUDED.public_key, inbox_iri=EXCLUDED.inbox_iri, outbox_iri=EXCLUDED.outbox_iri,
        followers_iri=EXCLUDED.followers_iri, following_iri=EXCLUDED.following_iri,
        shared_inbox_iri=EXCLUDED.shared_inbox_iri, updated_at=timezone('UTC',now())
        WHERE actors.private_key IS NULL
        AND NOT EXISTS (SELECT 1 FROM instances WHERE instances.actor_id=actors.id AND instances.is_home)
        RETURNING actors.*")
        .bind::<Text,_>(&document.preferred_username)
        .bind::<Text,_>(actor_type.val())
        .bind::<Text,_>(document.id.inner().as_str())
        .bind::<Text,_>(&document.public_key.public_key_pem)
        .bind::<Text,_>(document.inbox.as_str())
        .bind::<diesel::sql_types::Nullable<Text>,_>(document.outbox.as_ref().map(|u|u.as_str()))
        .bind::<diesel::sql_types::Nullable<Text>,_>(document.followers.as_ref().map(|u|u.as_str()))
        .bind::<diesel::sql_types::Nullable<Text>,_>(document.following.as_ref().map(|u|u.as_str()))
        .bind::<diesel::sql_types::Nullable<Text>,_>(document.shared_inbox().map(|u|u.as_str()))
        .get_result::<Actor>(conn).optional()?;
    saved.ok_or_else(|| {
        DbError::new(
            "Refusing to overwrite a local actor".into(),
            DbErrorKind::AlreadyExists,
        )
    })
}
