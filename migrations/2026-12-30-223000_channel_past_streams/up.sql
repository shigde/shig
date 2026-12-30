CREATE INDEX channel_stream_history_order ON streams (channel_id, date DESC, uuid DESC);
