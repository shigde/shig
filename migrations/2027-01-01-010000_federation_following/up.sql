CREATE TABLE federation_following (
    local_actor_id INTEGER NOT NULL REFERENCES actors(id),
    remote_actor TEXT NOT NULL,
    activity_id TEXT NOT NULL UNIQUE,
    inbox TEXT NOT NULL,
    name TEXT NOT NULL,
    domain TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending'
        CHECK (status IN ('pending', 'accepted', 'rejected', 'delivery_failed')),
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TIMESTAMPTZ DEFAULT now(),
    PRIMARY KEY (local_actor_id, remote_actor),
    UNIQUE (local_actor_id, domain)
);
CREATE INDEX federation_following_due ON federation_following (local_actor_id, next_attempt_at)
    WHERE status = 'pending' AND next_attempt_at IS NOT NULL;
