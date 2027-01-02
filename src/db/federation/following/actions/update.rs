use crate::db::error::DbResult;
use diesel::{
    prelude::*,
    sql_types::{Integer, Text},
};

#[derive(QueryableByName)]
pub struct UndoDelivery {
    #[diesel(sql_type = Text)]
    pub activity_id: String,
    #[diesel(sql_type = Text)]
    pub follow_id: String,
    #[diesel(sql_type = Text)]
    pub remote_actor: String,
    #[diesel(sql_type = Text)]
    pub inbox: String,
    #[diesel(sql_type = Integer)]
    pub attempts: i32,
}

pub fn claim(conn: &mut PgConnection, local: i32) -> DbResult<Option<UndoDelivery>> {
    Ok(diesel::sql_query(
        "WITH due AS (SELECT activity_id FROM federation_follow_undos
          WHERE local_actor_id=$1 AND next_attempt_at <= now()
          ORDER BY next_attempt_at, activity_id LIMIT 1 FOR UPDATE SKIP LOCKED)
         UPDATE federation_follow_undos u SET attempts=u.attempts+1, next_attempt_at=now()+interval '1 minute'
         FROM due WHERE u.activity_id=due.activity_id RETURNING u.*",
    ).bind::<Integer, _>(local).get_result(conn).optional()?)
}
