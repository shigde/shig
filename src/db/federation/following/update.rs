use super::Following;
use crate::db::error::DbResult;
use diesel::{prelude::*, sql_types::{Bool, Integer, Nullable, Text}};

pub fn finish_delivery(conn: &mut PgConnection, item: &Following, sent: bool) -> DbResult<()> {
    let status = (!sent && item.attempts >= 5).then_some("delivery_failed");
    diesel::sql_query(
        "UPDATE federation_following SET status = COALESCE($3, status),
             next_attempt_at = CASE WHEN $4 OR $3 IS NOT NULL THEN NULL ELSE now() + interval '1 minute' END
         WHERE activity_id = $1 AND attempts = $2 AND status = 'pending'",
    )
    .bind::<Text, _>(&item.activity_id)
    .bind::<Integer, _>(item.attempts)
    .bind::<Nullable<Text>, _>(status)
    .bind::<Bool, _>(sent)
    .execute(conn)?;
    Ok(())
}

pub fn decide(
    conn: &mut PgConnection,
    local: i32,
    activity: &str,
    remote: &str,
    accepted: bool,
) -> DbResult<()> {
    diesel::sql_query(
        "UPDATE federation_following SET status = $4, next_attempt_at = NULL
         WHERE local_actor_id = $1 AND activity_id = $2 AND remote_actor = $3 AND instance_verified
           AND status IN ('pending', 'delivery_failed')",
    )
    .bind::<Integer, _>(local)
    .bind::<Text, _>(activity)
    .bind::<Text, _>(remote)
    .bind::<Text, _>(if accepted { "accepted" } else { "rejected" })
    .execute(conn)?;
    Ok(())
}
