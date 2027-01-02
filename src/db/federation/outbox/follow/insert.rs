use crate::db::error::DbResult;
use diesel::{sql_types::{BigInt, Text}, PgConnection, RunQueryDsl};

pub fn enqueue_response(
    conn: &mut PgConnection,
    request_id: i64,
    activity: &str,
    payload: &str,
    inbox: &str,
) -> DbResult<()> {
    diesel::sql_query(
        "INSERT INTO federation_follow_responses (request_id, activity_id, payload, inbox)
         VALUES ($1, $2, $3, $4)",
    )
    .bind::<BigInt, _>(request_id)
    .bind::<Text, _>(activity)
    .bind::<Text, _>(payload)
    .bind::<Text, _>(inbox)
    .execute(conn)?;
    Ok(())
}
