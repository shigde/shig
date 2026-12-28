use crate::{
    db::error::{DbError, DbResult},
    models::federation::outbox::follow::responses::{DeliveryStatus, FollowResponseDelivery},
};
use chrono::NaiveDateTime;
use diesel::{
    prelude::*,
    sql_types::{BigInt, Integer, Nullable, Text, Timestamp},
};

#[derive(QueryableByName)]
struct DeliveryRow {
    #[diesel(sql_type = Text)]
    activity_id: String,
    #[diesel(sql_type = Text)]
    status: String,
    #[diesel(sql_type = Integer)]
    attempts: i32,
    #[diesel(sql_type = Nullable<Integer>)]
    last_http_status: Option<i32>,
    #[diesel(sql_type = Timestamp)]
    next_attempt_at: NaiveDateTime,
    #[diesel(sql_type = Nullable<Timestamp>)]
    completed_at: Option<NaiveDateTime>,
}

pub fn find(conn: &mut PgConnection, request_id: i64) -> DbResult<Option<FollowResponseDelivery>> {
    let row = diesel::sql_query("SELECT activity_id, status, attempts, last_http_status, CASE WHEN status='sending' THEN lease_until ELSE next_attempt_at END AS next_attempt_at, completed_at FROM federation_follow_responses WHERE request_id=$1")
        .bind::<BigInt, _>(request_id).get_result::<DeliveryRow>(conn).optional()?;
    row.map(|row| {
        let status = match row.status.as_str() {
            "pending" => DeliveryStatus::Pending,
            "sending" => DeliveryStatus::Sending,
            "delivered" => DeliveryStatus::Delivered,
            "failed" => DeliveryStatus::Failed,
            _ => return Err(DbError::from("Invalid Follow response delivery status")),
        };
        Ok(FollowResponseDelivery {
            activity_id: row
                .activity_id
                .parse()
                .map_err(|_| DbError::from("Invalid Follow response ID"))?,
            status,
            attempts: row.attempts,
            last_http_status: row.last_http_status,
            next_attempt_at: matches!(status, DeliveryStatus::Pending | DeliveryStatus::Sending)
                .then(|| row.next_attempt_at.and_utc()),
            completed_at: row.completed_at.map(|value| value.and_utc()),
        })
    })
    .transpose()
}
