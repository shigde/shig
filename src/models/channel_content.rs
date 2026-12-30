use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::{NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use crate::models::error::ApiError;

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ContentQuery {
    pub q: Option<String>,
    pub limit: Option<u16>,
    pub cursor: Option<String>,
    pub filter: Option<String>,
    #[serde(default)]
    pub owned: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentPage<T> {
    pub items: Vec<T>,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Cursor {
    pub context: String,
    pub as_of: NaiveDateTime,
    pub sort_at: NaiveDateTime,
    pub uuid: String,
    pub live: bool,
}

pub struct PageRequest {
    pub limit: usize,
    pub pattern: String,
    pub filter: String,
    pub context: String,
    pub as_of: NaiveDateTime,
    pub after: Option<Cursor>,
}

fn bad_request(message: &str) -> ApiError { ApiError::BadRequest { error_message: message.into() } }

impl PageRequest {
    pub fn parse(query: &ContentQuery, context: &str, allowed: &[&str]) -> Result<Self, ApiError> {
        let limit = query.limit.unwrap_or(12) as usize;
        if ![3, 12].contains(&limit) { return Err(bad_request("Page size must be 3 or 12")); }
        let needle = query.q.as_deref().unwrap_or("").trim();
        if needle.chars().count() > 200 { return Err(bad_request("Search must not exceed 200 characters")); }
        let filter = query.filter.as_deref().unwrap_or(allowed[0]);
        if !allowed.contains(&filter) { return Err(bad_request("Unsupported content filter")); }
        let context = serde_json::to_string(&(context, filter, needle)).unwrap();
        let after = query.cursor.as_deref().map(|encoded| {
            if encoded.len() > 4096 { return Err(bad_request("Invalid page cursor")); }
            let bytes = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| bad_request("Invalid page cursor"))?;
            let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| bad_request("Invalid page cursor"))?;
            if cursor.context != context || cursor.uuid.len() > 255 { return Err(bad_request("Cursor does not match this query")); }
            let now = Utc::now().naive_utc();
            if cursor.as_of < now - chrono::Duration::days(7) || cursor.as_of > now + chrono::Duration::minutes(5) {
                return Err(bad_request("Page cursor has expired"));
            }
            Ok(cursor)
        }).transpose()?;
        let as_of = after.as_ref().map(|cursor| cursor.as_of).unwrap_or_else(|| Utc::now().naive_utc());
        let pattern = if needle.is_empty() { String::new() } else {
            format!("%{}%", needle.replace('!', "!!").replace('%', "!%").replace('_', "!_"))
        };
        Ok(Self {limit, pattern, filter: filter.into(), context, as_of, after})
    }

    pub fn cursor(&self, sort_at: NaiveDateTime, uuid: String, live: bool) -> String {
        URL_SAFE_NO_PAD.encode(serde_json::to_vec(&Cursor {context: self.context.clone(), as_of: self.as_of, sort_at, uuid, live}).unwrap())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_and_search_are_bounded_and_literal() {
        assert!(PageRequest::parse(&ContentQuery {limit: Some(1000), ..Default::default()}, "x", &["programme"]).is_err());
        let page = PageRequest::parse(&ContentQuery {q: Some(" a_%! ".into()), ..Default::default()}, "x", &["programme"]).unwrap();
        assert_eq!(page.limit, 12);
        assert_eq!(page.pattern, "%a!_!%!!%");
    }

    #[test]
    fn cursor_is_bound_to_channel_search_and_filter() {
        let first = PageRequest::parse(&ContentQuery::default(), "channel-a", &["programme", "live"]).unwrap();
        let cursor = first.cursor(first.as_of, "uuid".into(), true);
        let query = ContentQuery {cursor: Some(cursor), ..Default::default()};
        let next = PageRequest::parse(&query, "channel-a", &["programme", "live"]).unwrap();
        assert_eq!(next.as_of, first.as_of);
        assert!(next.after.unwrap().live);
        assert!(PageRequest::parse(&query, "channel-b", &["programme", "live"]).is_err());
        assert!(PageRequest::parse(&ContentQuery {q: Some("changed".into()), ..query}, "channel-a", &["programme"]).is_err());
    }
}
