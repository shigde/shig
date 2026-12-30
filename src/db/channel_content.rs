use chrono::{Duration, NaiveDateTime};
use diesel::{prelude::*, sql_types::{BigInt, Bool, Integer, Text, Timestamp}};
use crate::models::{channel_content::{ContentPage, PageRequest}, error::ApiError,
    user::{recorded_video::RecordedVideo, recorded_video_preview::RecordedVideoPreview, stream_preview::StreamPreview}};

#[derive(QueryableByName)]
struct PageKey {
    #[diesel(sql_type = Text)]
    uuid: String,
    #[diesel(sql_type = Timestamp)]
    sort_at: NaiveDateTime,
    #[diesel(sql_type = Bool)]
    live: bool,
}

fn finish_keys(mut keys: Vec<PageKey>, page: &PageRequest) -> (Vec<String>, Option<String>) {
    let more = keys.len() > page.limit;
    keys.truncate(page.limit);
    let next = if more { keys.last().map(|key| page.cursor(key.sort_at, key.uuid.clone(), key.live)) } else { None };
    (keys.into_iter().map(|key| key.uuid).collect(), next)
}

pub fn streams(conn: &mut PgConnection, channel: &str, authenticated: bool, page: &PageRequest) -> Result<ContentPage<StreamPreview>, ApiError> {
    stream_page(conn, channel, authenticated, None, page)
}

pub fn owned_streams(conn: &mut PgConnection, channel: &str, owner: i32, page: &PageRequest) -> Result<ContentPage<StreamPreview>, ApiError> {
    stream_page(conn, channel, true, Some(owner), page)
}

fn stream_page(conn: &mut PgConnection, channel: &str, authenticated: bool, owner: Option<i32>, page: &PageRequest) -> Result<ContentPage<StreamPreview>, ApiError> {
    let after = page.after.as_ref();
    let (seek, order) = if page.filter == "past" {
        ("(s.date,s.uuid)<($8,$9)", "s.date DESC, s.uuid DESC")
    } else {
        ("((s.is_live=false AND $7=true) OR (s.is_live=$7 AND (s.date,s.uuid)>($8,$9)))", "s.is_live DESC, s.date ASC, s.uuid ASC")
    };
    // Only fixed SQL fragments are interpolated; every request value is bound.
    let keys = diesel::sql_query(format!("SELECT s.uuid, s.date AS sort_at, s.is_live AS live
        FROM streams s JOIN channels c ON c.id=s.channel_id JOIN users u ON u.id=s.user_id
        WHERE c.uuid=$1 AND u.active=true AND ($2 OR s.is_public=true) AND ($11=0 OR s.user_id=$11)
          AND (($4='past' AND (s.end_time IS NOT NULL OR (s.is_live=false AND s.date < $3)))
            OR ($4<>'past' AND s.end_time IS NULL AND (s.is_live=true OR s.date >= $3)
              AND ($4='programme' OR ($4='live' AND s.is_live=true) OR ($4='upcoming' AND s.is_live=false))))
          AND ($5='' OR (s.title || ' ' || COALESCE(s.description,'')) ILIKE $5 ESCAPE '!')
          AND (NOT $6 OR {seek})
        ORDER BY {order} LIMIT $10"))
        .bind::<Text,_>(channel).bind::<Bool,_>(authenticated)
        .bind::<Timestamp,_>(page.as_of - Duration::hours(2))
        .bind::<Text,_>(&page.filter).bind::<Text,_>(&page.pattern)
        .bind::<Bool,_>(after.is_some()).bind::<Bool,_>(after.is_some_and(|key| key.live))
        .bind::<Timestamp,_>(after.map(|key| key.sort_at).unwrap_or(page.as_of))
        .bind::<Text,_>(after.map(|key| key.uuid.as_str()).unwrap_or(""))
        .bind::<BigInt,_>((page.limit + 1) as i64)
        .bind::<Integer,_>(owner.unwrap_or(0)).load::<PageKey>(conn)?;
    let (ids, next_cursor) = finish_keys(keys, page);
    use crate::db::schema_views::stream_previews::dsl as preview;
    let rows = preview::stream_previews.filter(preview::uuid.eq_any(&ids))
        .filter(preview::content_type.eq("stream"))
        .filter(preview::is_public.eq(true).or(authenticated.into_sql::<Bool>()))
        .select(crate::db::stream_previews::StreamPreview::as_select()).load(conn)?;
    let delays = crate::db::stream_playback_settings::get_many(conn, &ids)?;
    let mut items: std::collections::HashMap<_,_> = rows.into_iter().map(|row| {
        let mut item = StreamPreview::from_dao(row);
        if let Some(delay) = delays.get(&item.uuid) { item.playback_delay = delay.clone(); }
        (item.uuid.clone(), item)
    }).collect();
    Ok(ContentPage {items: ids.iter().filter_map(|id| items.remove(id)).collect(), next_cursor})
}

fn replay_keys(conn: &mut PgConnection, channel: &str, authenticated: bool, owner: Option<i32>, page: &PageRequest) -> Result<(Vec<String>, Option<String>), ApiError> {
    let after = page.after.as_ref();
    let keys = diesel::sql_query("SELECT v.uuid, COALESCE(v.published_at,v.created_at) AS sort_at, false AS live
        FROM recorded_videos v JOIN channels c ON c.id=v.channel_id JOIN users u ON u.id=v.user_id
        WHERE c.uuid=$1 AND u.active=true
          AND (($3>0 AND v.user_id=$3) OR ($3=0 AND v.status='ready' AND v.published_at IS NOT NULL AND ($2 OR v.is_public=true)))
          AND ($4='all' OR ($4='published' AND v.published_at IS NOT NULL) OR ($4='unpublished' AND v.published_at IS NULL))
          AND ($5='' OR (v.title || ' ' || COALESCE(v.description,'')) ILIKE $5 ESCAPE '!')
          AND (NOT $6 OR (COALESCE(v.published_at,v.created_at),v.uuid)<($7,$8))
        ORDER BY COALESCE(v.published_at,v.created_at) DESC, v.uuid DESC LIMIT $9")
        .bind::<Text,_>(channel).bind::<Bool,_>(authenticated).bind::<Integer,_>(owner.unwrap_or(0))
        .bind::<Text,_>(&page.filter).bind::<Text,_>(&page.pattern)
        .bind::<Bool,_>(after.is_some()).bind::<Timestamp,_>(after.map(|key| key.sort_at).unwrap_or(page.as_of))
        .bind::<Text,_>(after.map(|key| key.uuid.as_str()).unwrap_or(""))
        .bind::<BigInt,_>((page.limit + 1) as i64).load::<PageKey>(conn)?;
    Ok(finish_keys(keys, page))
}

pub fn replays(conn: &mut PgConnection, channel: &str, authenticated: bool, page: &PageRequest) -> Result<ContentPage<RecordedVideoPreview>, ApiError> {
    let (ids, next_cursor) = replay_keys(conn, channel, authenticated, None, page)?;
    use crate::db::schema_views::recorded_video_previews::dsl as preview;
    let rows = preview::recorded_video_previews.filter(preview::uuid.eq_any(&ids))
        .filter(preview::is_public.eq(true).or(authenticated.into_sql::<Bool>()))
        .select(crate::db::recorded_video_previews::RecordedVideoPreview::as_select()).load(conn)?;
    let mut items: std::collections::HashMap<_,_> = RecordedVideoPreview::with_publication_dates(conn, rows)?
        .into_iter().map(|item| (item.uuid.clone(), item)).collect();
    Ok(ContentPage {items: ids.iter().filter_map(|id| items.remove(id)).collect(), next_cursor})
}

pub fn owned_replays(conn: &mut PgConnection, channel: &str, owner: i32, page: &PageRequest) -> Result<ContentPage<RecordedVideo>, ApiError> {
    let (ids, next_cursor) = replay_keys(conn, channel, true, Some(owner), page)?;
    let mut items: std::collections::HashMap<_,_> = crate::db::recorded_videos::find_many_owned(conn, &ids, owner)?
        .into_iter().map(|item| (item.uuid.clone(), item)).collect();
    Ok(ContentPage {items: ids.iter().filter_map(|id| items.remove(id)).collect(), next_cursor})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::channel_content::ContentQuery;
    use diesel::connection::SimpleConnection;

    #[test]
    #[ignore = "Requires SHIG_MIGRATION_TEST_DATABASE_URL; uses a temporary schema inside a rolled-back transaction"]
    fn channel_content_pages_filter_and_seek_on_database() {
        let url = std::env::var("SHIG_MIGRATION_TEST_DATABASE_URL").expect("test database URL required");
        let mut conn = PgConnection::establish(&url).unwrap();
        conn.test_transaction::<_, ApiError, _>(|conn| {
            let schema = format!("channel_pages_{}", uuid::Uuid::new_v4().simple());
            conn.batch_execute(&format!("CREATE SCHEMA {schema}; SET LOCAL search_path TO {schema}, public; SET LOCAL TIME ZONE 'UTC';"))?;
            crate::db::run_migrations(conn).expect("migrations must succeed in the isolated schema");
            conn.batch_execute("INSERT INTO actors (preferred_username, actor_type, actor_iri, created_at) VALUES
                ('alice', 'Person', 'https://example.test/alice', now()),
                ('channel-a', 'Group', 'https://example.test/channel-a', now()),
                ('bob', 'Person', 'https://example.test/bob', now()),
                ('channel-b', 'Group', 'https://example.test/channel-b', now());
                INSERT INTO users (name, email, user_uuid, user_role_id, password, active, actor_id, created_at) VALUES
                ('alice', 'alice@example.test', 'alice', 2, 'unused', true, 1, now()),
                ('bob', 'bob@example.test', 'bob', 2, 'unused', true, 3, now());
                INSERT INTO channels (uuid,user_id,actor_id,name,created_at) VALUES
                ('channel-a',1,2,'channel-a',now()), ('channel-b',2,4,'channel-b',now());
                INSERT INTO streams (uuid,user_id,channel_id,title,date,licence,is_public,created_at)
                SELECT 'planned-' || n,1,1,'Music ' || n,now()+interval '1 day',1,true,now() FROM generate_series(1,37) n;
                INSERT INTO streams (uuid,user_id,channel_id,title,date,licence,is_public,is_live,created_at) VALUES
                ('live',1,1,'Live music',now()-interval '4 days',1,true,true,now()),
                ('late',1,1,'Late music',now()-interval '1 hour',1,true,false,now()),
                ('expired',1,1,'Expired',now()-interval '3 hours',1,true,false,now()),
                ('ended',1,1,'Ended',now()+interval '1 day',1,true,false,now()),
                ('private',1,1,'Secret',now()+interval '1 day',1,false,false,now()),
                ('other-channel',2,2,'Other',now()+interval '1 day',1,true,false,now());
                UPDATE streams SET end_time=now() WHERE uuid='ended';
                INSERT INTO recorded_videos (uuid,source_stream_uuid,user_id,channel_id,title,licence,is_public,status,archive_prefix,published_at,created_at)
                SELECT 'replay-' || n,'live',1,1,'Replay ' || n,1,true,'ready','recordings/test',now(),now()-interval '1 day' FROM generate_series(1,25) n;
                INSERT INTO recorded_videos (uuid,source_stream_uuid,user_id,channel_id,title,licence,is_public,status,created_at) VALUES
                ('draft','live',1,1,'Unpublished',1,false,'pending',now());")?;

            let context = "streams:channel-a:false";
            let mut query = ContentQuery::default();
            let mut ids = Vec::new();
            loop {
                let request = PageRequest::parse(&query, context, &["programme", "live", "upcoming"])?;
                let page = streams(conn, "channel-a", false, &request)?;
                assert!(page.items.len() <= 12);
                ids.extend(page.items.into_iter().map(|item| item.uuid));
                query.cursor = page.next_cursor;
                if query.cursor.is_none() { break; }
            }
            assert_eq!(ids.len(), 39);
            assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 39);
            assert_eq!(&ids[..2], &["live", "late"]);
            let history = PageRequest::parse(&ContentQuery {filter: Some("past".into()), ..Default::default()}, "owner", &["programme", "past"])?;
            let past = owned_streams(conn, "channel-a", 1, &history)?;
            assert_eq!(past.items.iter().map(|item| item.uuid.as_str()).collect::<Vec<_>>(), vec!["ended", "expired"]);
            assert!(owned_streams(conn, "channel-a", 2, &history)?.items.is_empty());
            conn.batch_execute("INSERT INTO streams (uuid,user_id,channel_id,title,date,licence,is_public,created_at)
                SELECT 'past-' || n,1,1,'Past music ' || n,now()-interval '1 day' * (n+1),1,false,now() FROM generate_series(1,25) n;")?;
            let mut query = ContentQuery {filter: Some("past".into()), ..Default::default()};
            let mut past_ids = Vec::new();
            loop {
                let request = PageRequest::parse(&query, "owner", &["programme", "past"])?;
                let page = owned_streams(conn, "channel-a", 1, &request)?;
                assert!(page.items.len() <= 12);
                past_ids.extend(page.items.into_iter().map(|item| item.uuid));
                query.cursor = page.next_cursor;
                if query.cursor.is_none() { break; }
            }
            assert_eq!(past_ids.len(), 27);
            assert_eq!(past_ids.iter().collect::<std::collections::HashSet<_>>().len(), 27);
            for filter in ["live", "upcoming"] {
                let request = PageRequest::parse(&ContentQuery {limit: Some(3), filter: Some(filter.into()), ..Default::default()}, context, &["programme", "live", "upcoming"])?;
                let page = streams(conn, "channel-a", false, &request)?;
                assert!(page.items.len() <= 3);
                assert!(page.items.iter().all(|item| item.is_live == (filter == "live")));
            }
            let request = PageRequest::parse(&ContentQuery {q: Some("SECRET".into()), ..Default::default()}, context, &["programme"])?;
            assert!(streams(conn, "channel-a", false, &request)?.items.is_empty());
            assert_eq!(streams(conn, "channel-a", true, &request)?.items.len(), 1);
            let literal = PageRequest::parse(&ContentQuery {q: Some("%".into()), ..Default::default()}, context, &["programme"])?;
            assert!(streams(conn, "channel-a", false, &literal)?.items.is_empty());

            let mut query = ContentQuery::default();
            let mut replay_ids = Vec::new();
            loop {
                let request = PageRequest::parse(&query, "replays", &["published"])?;
                let page = replays(conn, "channel-a", false, &request)?;
                assert!(page.items.len() <= 12);
                assert!(page.items.iter().all(|item| item.published_at.is_some()));
                replay_ids.extend(page.items.into_iter().map(|item| item.uuid));
                query.cursor = page.next_cursor;
                if query.cursor.is_none() { break; }
            }
            assert_eq!(replay_ids.len(), 25);
            assert_eq!(replay_ids.iter().collect::<std::collections::HashSet<_>>().len(), 25);
            let request = PageRequest::parse(&ContentQuery {filter: Some("unpublished".into()), ..Default::default()}, "owner", &["all", "published", "unpublished"])?;
            assert_eq!(owned_replays(conn, "channel-a", 1, &request)?.items[0].uuid, "draft");
            assert!(owned_replays(conn, "channel-a", 2, &request)?.items.is_empty());
            Ok(())
        });
    }
}
