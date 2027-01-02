use crate::db::error::DbResult;
use diesel::{prelude::*, sql_types::Text};

pub fn by_activity(conn: &mut PgConnection, activity: &str) -> DbResult<()> {
    conn.transaction(|conn| {
        crate::db::federation::outbox::follow::delete::by_request_activity(conn, activity)?;
        diesel::sql_query("DELETE FROM federation_follow_requests WHERE activity_id = $1")
            .bind::<Text, _>(activity)
            .execute(conn)?;
        Ok(())
    })
}

pub fn by_instance_domain(conn: &mut PgConnection, local: i32, domain: &str) -> DbResult<()> {
    let requests = "SELECT r.id FROM federation_follow_requests r JOIN actors a ON a.id=r.follower_actor_id
        WHERE r.target_actor_id=$1 AND r.verified_instance_inbox IS NOT NULL AND a.actor_type='Application'
        AND lower(substring(a.actor_iri FROM '^https?://([^/:?#]+)'))=$2 FOR UPDATE OF r";
    conn.transaction(|conn| {
        diesel::sql_query(format!("DELETE FROM federation_follow_responses WHERE request_id IN ({requests})"))
            .bind::<diesel::sql_types::Integer, _>(local).bind::<Text, _>(domain).execute(conn)?;
        diesel::sql_query(format!("DELETE FROM federation_follow_requests WHERE id IN ({requests})"))
            .bind::<diesel::sql_types::Integer, _>(local).bind::<Text, _>(domain).execute(conn)?;
        Ok(())
    })
}

pub fn undo_verified(conn: &mut PgConnection, activity: &str, follower: i32, target: i32) -> DbResult<()> {
    use diesel::sql_types::{BigInt, Integer};
    #[derive(QueryableByName)]
    struct RequestId {
        #[diesel(sql_type = BigInt)]
        id: i64,
    }
    conn.transaction(|conn| {
        let request = diesel::sql_query("SELECT id FROM federation_follow_requests
            WHERE activity_id=$1 AND follower_actor_id=$2 AND target_actor_id=$3
            AND verified_instance_inbox IS NOT NULL FOR UPDATE")
            .bind::<Text, _>(activity).bind::<Integer, _>(follower).bind::<Integer, _>(target)
            .get_result::<RequestId>(conn).optional()?;
        if let Some(request) = request {
            diesel::sql_query("DELETE FROM federation_follow_responses WHERE request_id=$1")
                .bind::<BigInt, _>(request.id).execute(conn)?;
            diesel::sql_query("DELETE FROM federation_follow_requests WHERE id=$1")
                .bind::<BigInt, _>(request.id).execute(conn)?;
        }
        Ok(())
    })
}
