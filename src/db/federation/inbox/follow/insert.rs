use crate::db::error::{DbError, DbErrorKind, DbResult};
use diesel::{
    sql_types::{Integer, Text},
    OptionalExtension, PgConnection, RunQueryDsl,
};

#[derive(diesel::QueryableByName)]
struct Receipt {
    #[diesel(sql_type = Integer)]
    follower_actor_id: i32,
    #[diesel(sql_type = Integer)]
    target_actor_id: i32,
}

pub fn already_verified(conn: &mut PgConnection, activity: &str, follower: i32, target: i32) -> DbResult<bool> {
    let saved = diesel::sql_query(
        "SELECT follower_actor_id, target_actor_id FROM federation_follow_requests
         WHERE activity_id=$1 AND verified_instance_inbox IS NOT NULL",
    ).bind::<Text, _>(activity).get_result::<Receipt>(conn).optional()?;
    Ok(saved.is_some_and(|saved| saved.follower_actor_id == follower && saved.target_actor_id == target))
}

/// The unique activity ID makes concurrent/retried deliveries idempotent.
pub fn insert_pending(
    conn: &mut PgConnection,
    activity: &str,
    follower: i32,
    target: i32,
    verified_inbox: &str,
) -> DbResult<()> {
    diesel::sql_query(
        "INSERT INTO federation_follow_requests AS r
            (activity_id, follower_actor_id, target_actor_id, verified_instance_inbox)
         VALUES ($1,$2,$3,$4)
         ON CONFLICT (activity_id) DO UPDATE SET verified_instance_inbox = excluded.verified_instance_inbox
         WHERE r.verified_instance_inbox IS NULL AND r.follower_actor_id = excluded.follower_actor_id
           AND r.target_actor_id = excluded.target_actor_id",
    )
    .bind::<Text, _>(activity)
    .bind::<Integer, _>(follower)
    .bind::<Integer, _>(target)
    .bind::<Text, _>(verified_inbox)
    .execute(conn)?;
    let saved = diesel::sql_query("SELECT follower_actor_id, target_actor_id FROM federation_follow_requests WHERE activity_id=$1")
        .bind::<Text,_>(activity).get_result::<Receipt>(conn)?;
    if saved.follower_actor_id != follower || saved.target_actor_id != target {
        return Err(DbError::new(
            "Follow activity ID already belongs to a different request".into(),
            DbErrorKind::AlreadyExists,
        ));
    }
    Ok(())
}
