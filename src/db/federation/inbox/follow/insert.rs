use crate::db::error::{DbError, DbErrorKind, DbResult};
use diesel::{
    sql_types::{Integer, Text},
    PgConnection, RunQueryDsl,
};

#[derive(diesel::QueryableByName)]
struct Receipt {
    #[diesel(sql_type = Integer)]
    follower_actor_id: i32,
    #[diesel(sql_type = Integer)]
    target_actor_id: i32,
}

/// The unique activity ID makes concurrent/retried deliveries idempotent.
pub fn insert_pending(
    conn: &mut PgConnection,
    activity: &str,
    follower: i32,
    target: i32,
) -> DbResult<()> {
    diesel::sql_query(
        "INSERT INTO federation_follow_requests (activity_id, follower_actor_id, target_actor_id)
        VALUES ($1,$2,$3) ON CONFLICT (activity_id) DO NOTHING",
    )
    .bind::<Text, _>(activity)
    .bind::<Integer, _>(follower)
    .bind::<Integer, _>(target)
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
