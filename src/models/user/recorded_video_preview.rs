use crate::db::recorded_video_previews::read::{
    find_all_recorded_video_previews, find_all_recorded_video_previews_by_channel, find_recorded_video_preview_by_uuid,
};
use crate::db::recorded_video_previews::RecordedVideoPreview as RecordedVideoPreviewDAO;
use crate::db::DbPool;
use crate::models::error::ApiError;
use actix_web::web::Data;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};
use diesel::prelude::*;

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct RecordedVideoPreview {
    pub uuid: String,
    pub title: String,
    pub thumbnail: String,
    pub description: String,
    pub support: String,
    pub date: NaiveDateTime,
    pub published_at: Option<NaiveDateTime>,
    pub start_time: Option<NaiveDateTime>,
    pub end_time: Option<NaiveDateTime>,
    pub viewer: u64,
    pub likes: u64,
    pub dislikes: u64,
    pub is_live: bool,
    pub is_public: bool,
    pub owner_name: String,
    pub owner_uuid: String,
    pub owner_avatar: String,
    pub channel_name: String,
    pub channel_uuid: String,
    pub channel_display_name: String,
    #[serde(rename = "type")]
    pub content_type: String,
    pub source_stream_uuid: Option<String>,
    pub duration_ms: Option<i64>,
}

impl RecordedVideoPreview {
    pub(crate) fn fetch(
        pool: &Data<DbPool>,
        stream_uuid: String,
        authenticated: bool,
    ) -> Result<RecordedVideoPreview, ApiError> {
        let mut conn = pool.get()?;
        let stream = find_recorded_video_preview_by_uuid(&mut conn, stream_uuid, authenticated)?;
        Ok(Self::with_publication_dates(&mut conn, vec![stream])?.remove(0))
    }

    pub(crate) fn fetch_all(
        pool: &Data<DbPool>,
        authenticated: bool,
    ) -> Result<Vec<RecordedVideoPreview>, ApiError> {
        let mut conn = pool.get()?;
        let streams = find_all_recorded_video_previews(&mut conn, authenticated)?;
        Self::with_publication_dates(&mut conn, streams)
    }

    pub(crate) fn fetch_all_by_channel(
        pool: &Data<DbPool>,
        channel_uuid: String,
        authenticated: bool,
    ) -> Result<Vec<RecordedVideoPreview>, ApiError> {
        let mut conn = pool.get()?;
        let streams = find_all_recorded_video_previews_by_channel(&mut conn, channel_uuid, authenticated)?;
        Self::with_publication_dates(&mut conn, streams)
    }

    pub(crate) fn with_publication_dates(conn: &mut diesel::PgConnection, rows: Vec<RecordedVideoPreviewDAO>) -> Result<Vec<Self>, ApiError> {
        use crate::db::schema::recorded_videos::dsl::{recorded_videos, uuid, published_at};
        let ids: Vec<_> = rows.iter().map(|row| row.uuid.as_str()).collect();
        let dates: std::collections::HashMap<String, Option<NaiveDateTime>> = recorded_videos
            .filter(uuid.eq_any(ids)).select((uuid, published_at))
            .load::<(String, Option<NaiveDateTime>)>(conn)?.into_iter().collect();
        Ok(rows.into_iter().map(|row| {
            let published = dates.get(&row.uuid).copied().flatten();
            let mut preview = Self::from_dao(row);
            preview.published_at = published;
            preview
        }).collect())
    }

    fn from_dao(dao: RecordedVideoPreviewDAO) -> Self {
        RecordedVideoPreview {
            uuid: dao.uuid.to_string(),
            title: dao.title.to_string(),
            thumbnail: dao.thumbnail.unwrap_or("".to_string()),
            description: dao.description.unwrap_or("".to_string()),
            support: dao.support.unwrap_or("".to_string()),
            date: dao.date,
            published_at: None,
            start_time: dao.start_time,
            end_time: dao.end_time,
            viewer: dao.view_count as u64,
            likes: dao.like_count as u64,
            dislikes: 0,
            is_live: dao.is_live,
            is_public: dao.is_public,
            owner_name: dao.owner_name,
            owner_uuid: dao.owner_uuid,
            owner_avatar: dao.owner_avatar.unwrap_or("".to_string()),
            channel_name: dao.channel_name,
            channel_uuid: dao.channel_uuid,
            channel_display_name: dao.channel_display_name,
            content_type: dao.content_type,
            source_stream_uuid: dao.source_stream_uuid,
            duration_ms: dao.duration_ms,
        }
    }
}
