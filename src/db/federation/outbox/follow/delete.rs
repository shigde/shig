use crate::db::error::DbResult;
use diesel::{sql_types::Text, PgConnection, RunQueryDsl};

pub fn by_request_activity(conn: &mut PgConnection, activity: &str) -> DbResult<()> {
    diesel::sql_query(
        "DELETE FROM federation_follow_responses
         WHERE request_id IN (SELECT id FROM federation_follow_requests WHERE activity_id = $1)",
    )
    .bind::<Text, _>(activity)
    .execute(conn)?;
    Ok(())
}
