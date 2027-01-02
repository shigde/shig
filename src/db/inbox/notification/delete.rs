use crate::db::{error::DbResult, schema::notifications};
use diesel::prelude::*;

pub fn by_event(conn: &mut PgConnection, event: &str) -> DbResult<()> {
    diesel::delete(notifications::table.filter(notifications::event_key.eq(event)))
        .execute(conn)?;
    Ok(())
}
