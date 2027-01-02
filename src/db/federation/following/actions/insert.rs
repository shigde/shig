use crate::db::error::DbResult;
use diesel::{
    prelude::*,
    sql_types::{Integer, Text},
};

pub fn block(conn: &mut PgConnection, local: i32, domain: &str, name: &str) -> DbResult<()> {
    diesel::sql_query(
        "INSERT INTO federation_instance_blocks (local_actor_id,domain,name) VALUES ($1,$2,$3)
         ON CONFLICT (local_actor_id,domain) DO NOTHING",
    )
    .bind::<Integer, _>(local)
    .bind::<Text, _>(domain)
    .bind::<Text, _>(name)
    .execute(conn)?;
    Ok(())
}

pub fn enqueue_undo(
    conn: &mut PgConnection,
    follow: &super::super::Following,
    activity: &str,
) -> DbResult<()> {
    diesel::sql_query(
        "INSERT INTO federation_follow_undos (activity_id,local_actor_id,domain,follow_id,remote_actor,inbox,next_attempt_at)
         VALUES ($1,$2,$3,$4,$5,$6,GREATEST(now(), $7))
         ON CONFLICT (follow_id) DO NOTHING",
    ).bind::<Text, _>(activity).bind::<Integer, _>(follow.local_actor_id).bind::<Text, _>(&follow.domain)
     .bind::<Text, _>(&follow.activity_id).bind::<Text, _>(&follow.remote_actor).bind::<Text, _>(&follow.inbox)
     .bind::<diesel::sql_types::Nullable<diesel::sql_types::Timestamptz>, _>(follow.next_attempt_at)
     .execute(conn)?;
    Ok(())
}
