use crate::db::error::DbResult;
use diesel::{
    prelude::*,
    sql_types::{Bool, Integer, Text},
};

#[derive(QueryableByName)]
pub struct Restriction {
    #[diesel(sql_type = Bool)]
    pub blocked: bool,
    #[diesel(sql_type = Bool)]
    pub undo_pending: bool,
}

pub fn restriction(conn: &mut PgConnection, local: i32, domain: &str) -> DbResult<Restriction> {
    Ok(diesel::sql_query(
        "SELECT EXISTS(SELECT 1 FROM federation_instance_blocks WHERE local_actor_id=$1 AND domain=$2) AS blocked,
                EXISTS(SELECT 1 FROM federation_follow_undos WHERE local_actor_id=$1 AND domain=$2) AS undo_pending",
    ).bind::<Integer, _>(local).bind::<Text, _>(domain).get_result(conn)?)
}
