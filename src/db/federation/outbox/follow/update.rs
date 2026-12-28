use super::claim::ClaimedResponse;
use crate::{db::error::DbResult, models::federation::outbox::follow::responses::DeliveryStatus};
use diesel::{
    prelude::*,
    sql_types::{BigInt, Integer, Nullable, Text, Uuid},
};

pub fn finish(
    conn: &mut PgConnection,
    response: &ClaimedResponse,
    status: DeliveryStatus,
    http_status: Option<u16>,
) -> DbResult<bool> {
    let status = match status {
        DeliveryStatus::Delivered => "delivered",
        DeliveryStatus::Failed => "failed",
        DeliveryStatus::Pending => "pending",
        DeliveryStatus::Sending => return Ok(false),
    };
    let delay = match response.attempts {
        0 | 1 => 60_i64,
        2 => 300,
        3 => 1800,
        _ => 3600,
    };
    Ok(diesel::sql_query(
        "UPDATE federation_follow_responses SET status=$3, last_http_status=$4,
             next_attempt_at=timezone('UTC',now()) + ($5 * interval '1 second'),
             completed_at=CASE WHEN $3 IN ('delivered','failed') THEN timezone('UTC',now()) ELSE NULL END,
             lease_until=NULL, claim_token=NULL
         WHERE request_id=$1 AND claim_token=$2 AND status='sending'",
    ).bind::<BigInt, _>(response.request_id).bind::<Uuid, _>(response.claim_token)
        .bind::<Text, _>(status).bind::<Nullable<Integer>, _>(http_status.map(i32::from))
        .bind::<BigInt, _>(delay).execute(conn)? == 1)
}
