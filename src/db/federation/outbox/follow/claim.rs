use crate::db::error::DbResult;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Integer, Text, Uuid},
};

#[derive(QueryableByName)]
pub struct ClaimedResponse {
    #[diesel(sql_type = BigInt)]
    pub request_id: i64,
    #[diesel(sql_type = Text)]
    pub payload: String,
    #[diesel(sql_type = Text)]
    pub inbox: String,
    #[diesel(sql_type = Integer)]
    pub attempts: i32,
    #[diesel(sql_type = Uuid)]
    pub claim_token: uuid::Uuid,
}

pub fn next(conn: &mut PgConnection, local_actor_id: i32) -> DbResult<Option<ClaimedResponse>> {
    let token = uuid::Uuid::new_v4();
    Ok(diesel::sql_query(
        "WITH candidate AS (
            SELECT s.request_id FROM federation_follow_responses s
            JOIN federation_follow_requests r ON r.id=s.request_id
            JOIN actors a ON a.id=r.follower_actor_id
            WHERE r.target_actor_id=$1 AND r.status IN ('accepted','rejected')
              AND r.verified_instance_inbox IS NOT NULL AND a.actor_type='Application'
              AND s.next_attempt_at <= timezone('UTC',now())
              AND (s.status='pending' OR (s.status='sending' AND s.lease_until <= timezone('UTC',now())))
            ORDER BY s.next_attempt_at, s.request_id FOR UPDATE OF s SKIP LOCKED LIMIT 1
         ) UPDATE federation_follow_responses s
         SET status='sending', attempts=attempts+1, claim_token=$2,
             lease_until=timezone('UTC',now()) + interval '2 minutes'
         FROM candidate c JOIN federation_follow_requests r ON r.id=c.request_id
         WHERE s.request_id=c.request_id
         RETURNING s.request_id, s.payload, r.verified_instance_inbox AS inbox, s.attempts, s.claim_token",
    ).bind::<Integer, _>(local_actor_id).bind::<Uuid, _>(token).get_result(conn).optional()?)
}
