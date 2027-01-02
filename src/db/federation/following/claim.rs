use super::Following;
use crate::db::error::DbResult;
use diesel::{prelude::*, sql_types::{Integer}};

pub fn claim(conn: &mut PgConnection, local: i32) -> DbResult<Option<Following>> {
    Ok(diesel::sql_query(
        "WITH due AS (
             SELECT activity_id FROM federation_following WHERE local_actor_id = $1 AND status = 'pending'
                 AND instance_verified AND next_attempt_at <= now()
             ORDER BY next_attempt_at, activity_id LIMIT 1 FOR UPDATE SKIP LOCKED
         )
         UPDATE federation_following f SET attempts = attempts + 1, next_attempt_at = now() + interval '1 minute'
         FROM due WHERE f.activity_id = due.activity_id
         RETURNING f.*",
    )
    .bind::<Integer, _>(local)
    .get_result(conn).optional()?)
}
