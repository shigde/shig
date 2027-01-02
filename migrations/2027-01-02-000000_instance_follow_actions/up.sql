CREATE TABLE federation_instance_blocks (
    local_actor_id INTEGER NOT NULL REFERENCES actors(id),
    domain TEXT NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (local_actor_id, domain)
);

CREATE TABLE federation_follow_undos (
    activity_id TEXT PRIMARY KEY,
    local_actor_id INTEGER NOT NULL REFERENCES actors(id),
    domain TEXT NOT NULL,
    follow_id TEXT NOT NULL UNIQUE,
    remote_actor TEXT NOT NULL,
    inbox TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ NOT NULL
);
CREATE INDEX federation_follow_undos_due ON federation_follow_undos (local_actor_id, next_attempt_at);
