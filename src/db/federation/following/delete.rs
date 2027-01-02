use crate::db::{error::DbResult, schema::federation_following};
use diesel::prelude::*;

pub fn by_activity(conn: &mut PgConnection, activity: &str) -> DbResult<()> {
    diesel::delete(
        federation_following::table.filter(federation_following::activity_id.eq(activity)),
    )
    .execute(conn)?;
    Ok(())
}
