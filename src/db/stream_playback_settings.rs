use diesel::{sql_types::{Integer, Text}, PgConnection, OptionalExtension, RunQueryDsl};

#[derive(diesel::QueryableByName)]
struct DelayRow {
    #[diesel(sql_type = Text)]
    delay: String,
}

pub fn get(conn: &mut PgConnection, stream_uuid: &str) -> Result<String, diesel::result::Error> {
    Ok(diesel::sql_query("SELECT p.delay FROM stream_playback_settings p JOIN streams s ON s.id=p.stream_id WHERE s.uuid=$1")
        .bind::<Text, _>(stream_uuid).get_result::<DelayRow>(conn).optional()?
        .map_or_else(|| "auto".to_owned(), |row| row.delay))
}

#[derive(diesel::QueryableByName)]
struct StreamDelayRow {
    #[diesel(sql_type = Text)]
    uuid: String,
    #[diesel(sql_type = Text)]
    delay: String,
}

pub fn get_many(conn: &mut PgConnection, uuids: &[String]) -> Result<std::collections::HashMap<String, String>, diesel::result::Error> {
    let rows = diesel::sql_query("SELECT s.uuid, p.delay FROM stream_playback_settings p JOIN streams s ON s.id=p.stream_id WHERE s.uuid=ANY($1)")
        .bind::<diesel::sql_types::Array<Text>, _>(uuids).load::<StreamDelayRow>(conn)?;
    Ok(rows.into_iter().map(|row| (row.uuid, row.delay)).collect())
}

pub fn set(conn: &mut PgConnection, stream_id: i32, delay: &str) -> Result<(), diesel::result::Error> {
    diesel::sql_query("INSERT INTO stream_playback_settings (stream_id, delay) VALUES ($1,$2) ON CONFLICT (stream_id) DO UPDATE SET delay=EXCLUDED.delay")
        .bind::<Integer, _>(stream_id).bind::<Text, _>(delay).execute(conn)?;
    Ok(())
}

pub fn valid(delay: &str) -> bool {
    matches!(delay, "auto" | "100ms" | "200ms" | "350ms" | "500ms" | "1s")
}

#[cfg(test)]
mod tests {
    #[test]
    fn accepts_only_supported_audio_video_delays() {
        for value in ["auto", "100ms", "200ms", "350ms", "500ms", "1s"] {
            assert!(super::valid(value));
        }
        for value in ["instant", "0", "-1ms", "100s", "", "AUTO"] {
            assert!(!super::valid(value));
        }
    }
}
