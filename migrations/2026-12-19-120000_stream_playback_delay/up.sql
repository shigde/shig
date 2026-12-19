CREATE TABLE stream_playback_settings (
    stream_id INTEGER PRIMARY KEY REFERENCES streams(id) ON DELETE CASCADE,
    delay TEXT NOT NULL DEFAULT 'auto' CHECK (delay IN ('auto', '100ms', '200ms', '350ms', '500ms', '1s'))
);
