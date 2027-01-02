use super::Following;
use crate::db::error::DbResult;
use diesel::{
    prelude::*,
    sql_types::{Integer, Text},
};

pub fn enqueue(
    conn: &mut PgConnection,
    local: i32,
    domain: &str,
    name: &str,
    remote: &str,
    inbox: &str,
    activity: &str,
) -> DbResult<Following> {
    Ok(diesel::sql_query(
        "INSERT INTO federation_following AS f (local_actor_id, domain, name, remote_actor, inbox, activity_id, instance_verified)
         VALUES ($1, $2, $3, $4, $5, $6, true)
         ON CONFLICT (local_actor_id, domain) DO UPDATE SET
            status = CASE WHEN NOT f.instance_verified OR (f.status = 'delivery_failed' AND f.remote_actor = excluded.remote_actor) THEN 'pending' ELSE f.status END,
            attempts = CASE WHEN NOT f.instance_verified OR (f.status = 'delivery_failed' AND f.remote_actor = excluded.remote_actor) THEN 0 ELSE f.attempts END,
            next_attempt_at = CASE WHEN NOT f.instance_verified OR (f.status = 'delivery_failed' AND f.remote_actor = excluded.remote_actor) THEN now() ELSE f.next_attempt_at END,
            inbox = CASE WHEN NOT f.instance_verified OR (f.status = 'delivery_failed' AND f.remote_actor = excluded.remote_actor) THEN excluded.inbox ELSE f.inbox END,
            activity_id = CASE WHEN NOT f.instance_verified THEN excluded.activity_id ELSE f.activity_id END,
            remote_actor = CASE WHEN NOT f.instance_verified THEN excluded.remote_actor ELSE f.remote_actor END,
            name = CASE WHEN NOT f.instance_verified THEN excluded.name ELSE f.name END,
            instance_verified = true
         RETURNING f.*",
    )
    .bind::<Integer, _>(local)
    .bind::<Text, _>(domain)
    .bind::<Text, _>(name)
    .bind::<Text, _>(remote)
    .bind::<Text, _>(inbox)
    .bind::<Text, _>(activity)
    .get_result(conn)?)
}

pub fn insert_without_delivery(
    conn: &mut PgConnection,
    follow: UnscheduledFollow<'_>,
) -> DbResult<()> {
    use crate::db::schema::federation_following as following;
    diesel::insert_into(following::table)
        .values((
            following::local_actor_id.eq(follow.local_actor_id),
            following::remote_actor.eq(follow.remote_actor),
            following::activity_id.eq(follow.activity_id),
            following::inbox.eq(follow.inbox),
            following::name.eq(follow.name),
            following::domain.eq(follow.domain),
            following::status.eq(follow.status),
            following::instance_verified.eq(true),
            following::next_attempt_at.eq(None::<chrono::DateTime<chrono::Utc>>),
        ))
        .on_conflict(following::activity_id)
        .do_nothing()
        .execute(conn)?;
    Ok(())
}

pub struct UnscheduledFollow<'a> {
    pub local_actor_id: i32,
    pub remote_actor: &'a str,
    pub activity_id: &'a str,
    pub inbox: &'a str,
    pub name: &'a str,
    pub domain: &'a str,
    pub status: &'a str,
}
