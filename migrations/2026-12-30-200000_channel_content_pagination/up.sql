CREATE INDEX channel_programme_order ON streams (channel_id, is_live DESC, date ASC, uuid ASC) WHERE end_time IS NULL;
CREATE INDEX channel_replay_order ON recorded_videos (channel_id, (COALESCE(published_at, created_at)) DESC, uuid DESC);
CREATE INDEX channel_stream_search ON streams USING gin ((title || ' ' || COALESCE(description, '')) gin_trgm_ops);
CREATE INDEX channel_replay_search ON recorded_videos USING gin ((title || ' ' || COALESCE(description, '')) gin_trgm_ops);
