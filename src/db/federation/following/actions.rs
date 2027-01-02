pub mod delete;
pub mod insert;
pub mod read;
pub mod update;

use crate::db::error::DbResult;
use diesel::{prelude::*, sql_types::Integer};

pub fn lock(conn: &mut PgConnection, local: i32) -> DbResult<()> {
    diesel::sql_query("SELECT pg_advisory_xact_lock(593019714, $1)")
        .bind::<Integer, _>(local)
        .execute(conn)?;
    Ok(())
}
