use super::Following;
use crate::db::error::DbResult;
use diesel::{prelude::*, sql_types::{BigInt, Bool, Nullable}};

const LIMIT: i64 = 50;

pub struct FollowingPage {
    pub following: Vec<Following>,
    pub offset: i64,
    pub next_offset: Option<i64>,
}

pub fn list(conn: &mut PgConnection, offset: i64, confirmed: Option<bool>) -> DbResult<FollowingPage> {
    let mut following = diesel::sql_query(
        "SELECT f.* FROM federation_following f
         JOIN instances i ON i.actor_id = f.local_actor_id AND i.is_home
         WHERE f.instance_verified AND ($3 IS NULL OR (f.status = 'accepted') = $3)
         ORDER BY f.domain LIMIT $1 OFFSET $2",
    )
    .bind::<BigInt, _>(LIMIT + 1)
    .bind::<BigInt, _>(offset)
    .bind::<Nullable<Bool>, _>(confirmed)
    .load(conn)?;
    let next_offset = (following.len() as i64 > LIMIT).then(|| offset.saturating_add(LIMIT));
    following.truncate(LIMIT as usize);
    Ok(FollowingPage {
        following,
        offset,
        next_offset,
    })
}
