use crate::db::error::DbResult;
use diesel::prelude::*;

pub fn delete_actor_by_id(conn: &mut PgConnection, actor_id: i32) -> DbResult<()> {
    use crate::db::schema::actors::dsl::actors;
    use crate::db::schema::actors::id;

    diesel::delete(actors.filter(id.eq(actor_id))).execute(conn)?;
    Ok(())
}

pub fn delete_remote_application(conn: &mut PgConnection, iri: &str, inbox: &str) -> DbResult<()> {
    use crate::db::{actors::ActorType, schema::actors};
    diesel::delete(actors::table
        .filter(actors::actor_iri.eq(iri))
        .filter(actors::inbox_iri.eq(inbox))
        .filter(actors::actor_type.eq(ActorType::Application.val()))
        .filter(actors::private_key.is_null()))
        .execute(conn)?;
    Ok(())
}
