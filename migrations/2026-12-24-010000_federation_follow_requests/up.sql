CREATE TABLE federation_follow_requests (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    activity_id TEXT NOT NULL UNIQUE,
    follower_actor_id INTEGER NOT NULL REFERENCES actors(id),
    target_actor_id INTEGER NOT NULL REFERENCES actors(id),
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status = 'pending'),
    created_at TIMESTAMP NOT NULL DEFAULT (now() AT TIME ZONE 'UTC'),
    CHECK (follower_actor_id <> target_actor_id)
);
CREATE INDEX federation_follow_requests_target ON federation_follow_requests (target_actor_id, created_at);
