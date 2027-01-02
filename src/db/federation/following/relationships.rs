use crate::db::error::DbResult;
use diesel::{prelude::*, sql_types::{BigInt, Bool, Text}};

#[derive(QueryableByName, serde::Serialize)]
pub struct Relationship {
    #[diesel(sql_type = Text)]
    pub name: String,
    #[diesel(sql_type = Text)]
    pub domain: String,
    #[diesel(sql_type = Bool)]
    pub follower: bool,
    #[diesel(sql_type = Bool)]
    pub following: bool,
    #[diesel(sql_type = Bool)]
    pub blocked: bool,
}

#[derive(QueryableByName, serde::Serialize)]
pub struct RequestCounts {
    #[diesel(sql_type = BigInt)]
    pub inbox: i64,
    #[diesel(sql_type = BigInt)]
    pub outbox: i64,
}

pub const LIMIT: i64 = 50;

pub fn list(conn: &mut PgConnection, offset: i64) -> DbResult<Vec<Relationship>> {
    Ok(diesel::sql_query(
        "WITH directions AS (
            SELECT a.preferred_username AS name,
                   lower(substring(a.actor_iri FROM '^https?://([^/:?#]+)')) AS domain,
                   true AS follower, false AS following, false AS blocked
            FROM federation_follow_requests r
            JOIN instances i ON i.actor_id = r.target_actor_id AND i.is_home
            JOIN actors a ON a.id = r.follower_actor_id AND a.actor_type = 'Application'
            WHERE r.status = 'accepted' AND r.verified_instance_inbox IS NOT NULL
            UNION ALL
            SELECT f.name, lower(f.domain), false, true, false
            FROM federation_following f
            JOIN instances i ON i.actor_id = f.local_actor_id AND i.is_home
            WHERE f.status = 'accepted' AND f.instance_verified
            UNION ALL
            SELECT b.name, b.domain, false, false, true
            FROM federation_instance_blocks b
            JOIN instances i ON i.actor_id=b.local_actor_id AND i.is_home
        )
        SELECT COALESCE(max(name) FILTER (WHERE following), max(name)) AS name, domain,
               bool_or(follower) AS follower, bool_or(following) AS following, bool_or(blocked) AS blocked
        FROM directions WHERE domain IS NOT NULL
        GROUP BY domain ORDER BY domain LIMIT $1 OFFSET $2",
    ).bind::<BigInt, _>(LIMIT + 1).bind::<BigInt, _>(offset).load(conn)?)
}

pub fn counts(conn: &mut PgConnection) -> DbResult<RequestCounts> {
    Ok(diesel::sql_query(
        "SELECT
            (SELECT count(*) FROM federation_follow_requests r
             JOIN instances i ON i.actor_id = r.target_actor_id AND i.is_home
             JOIN actors a ON a.id = r.follower_actor_id AND a.actor_type = 'Application'
             WHERE r.status = 'pending' AND r.verified_instance_inbox IS NOT NULL) AS inbox,
            (SELECT count(*) FROM federation_following f
             JOIN instances i ON i.actor_id = f.local_actor_id AND i.is_home
             WHERE f.status = 'pending' AND f.instance_verified) AS outbox",
    ).get_result(conn)?)
}
