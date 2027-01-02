use crate::db::error::DbResult;
use diesel::{
    prelude::*,
    sql_types::{Integer, Text},
};

pub fn unblock(conn: &mut PgConnection, local: i32, domain: &str) -> DbResult<()> {
    diesel::sql_query(
        "DELETE FROM federation_instance_blocks WHERE local_actor_id=$1 AND domain=$2",
    )
    .bind::<Integer, _>(local)
    .bind::<Text, _>(domain)
    .execute(conn)?;
    Ok(())
}

pub fn outgoing(
    conn: &mut PgConnection,
    local: i32,
    domain: &str,
    include_pending: bool,
) -> DbResult<Option<super::super::Following>> {
    Ok(diesel::sql_query(
        "DELETE FROM federation_following WHERE local_actor_id=$1 AND domain=$2 AND instance_verified
         AND (status='accepted' OR $3) RETURNING *",
    ).bind::<Integer, _>(local).bind::<Text, _>(domain).bind::<diesel::sql_types::Bool, _>(include_pending)
     .get_result(conn).optional()?)
}

pub fn finish_undo(conn: &mut PgConnection, item: &super::update::UndoDelivery) -> DbResult<()> {
    diesel::sql_query("DELETE FROM federation_follow_undos WHERE activity_id=$1 AND attempts=$2")
        .bind::<Text, _>(&item.activity_id)
        .bind::<Integer, _>(item.attempts)
        .execute(conn)?;
    Ok(())
}
