use crate::db::stream_previews::read::{
    find_all_stream_previews, find_all_stream_previews_by_channel, find_stream_preview_by_uuid,
};
use crate::db::stream_previews::StreamPreview as StreamPreviewDAO;
use crate::db::DbPool;
use crate::models::error::ApiError;
use actix_web::web::Data;
use chrono::NaiveDateTime;
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct StreamPreview {
    pub playback_delay: String,
    pub uuid: String,
    pub title: String,
    pub thumbnail: String,
    pub description: String,
    pub support: String,
    pub date: NaiveDateTime,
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

impl StreamPreview {
    pub(crate) fn fetch(
        pool: &Data<DbPool>,
        stream_uuid: String,
        authenticated: bool,
    ) -> Result<StreamPreview, ApiError> {
        let mut conn = pool.get()?;
        let stream = find_stream_preview_by_uuid(&mut conn, stream_uuid.clone(), authenticated)?;
        let mut result = Self::from_dao(stream);
        result.playback_delay = crate::db::stream_playback_settings::get(&mut conn, &stream_uuid)?;
        Ok(result)
    }

    pub(crate) fn fetch_all(
        pool: &Data<DbPool>,
        authenticated: bool,
    ) -> Result<Vec<StreamPreview>, ApiError> {
        let mut conn = pool.get()?;
        let streams = find_all_stream_previews(&mut conn, authenticated)?;
        let uuids: Vec<String> = streams.iter().map(|stream| stream.uuid.clone()).collect();
        let delays = crate::db::stream_playback_settings::get_many(&mut conn, &uuids)?;
        let return_list = streams.into_iter().map(|stream| {
            let mut result = Self::from_dao(stream);
            if let Some(delay) = delays.get(&result.uuid) { result.playback_delay = delay.clone(); }
            result
        }).collect();
        Ok(return_list)
    }

    pub(crate) fn fetch_all_by_channel(
        pool: &Data<DbPool>,
        channel_uuid: String,
        authenticated: bool,
    ) -> Result<Vec<StreamPreview>, ApiError> {
        let mut conn = pool.get()?;
        let streams = find_all_stream_previews_by_channel(&mut conn, channel_uuid, authenticated)?;
        let uuids: Vec<String> = streams.iter().map(|stream| stream.uuid.clone()).collect();
        let delays = crate::db::stream_playback_settings::get_many(&mut conn, &uuids)?;
        let return_list = streams.into_iter().map(|stream| {
            let mut result = Self::from_dao(stream);
            if let Some(delay) = delays.get(&result.uuid) { result.playback_delay = delay.clone(); }
            result
        }).collect();
        Ok(return_list)
    }

    pub(crate) fn from_dao(dao: StreamPreviewDAO) -> Self {
        StreamPreview {
            playback_delay: "auto".into(),
            uuid: dao.uuid.to_string(),
            title: dao.title.to_string(),
            thumbnail: dao.thumbnail.unwrap_or("".to_string()),
            description: dao.description.unwrap_or("".to_string()),
            support: dao.support.unwrap_or("".to_string()),
            date: dao.date,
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
