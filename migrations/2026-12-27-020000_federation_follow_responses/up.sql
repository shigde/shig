CREATE TABLE federation_follow_responses (
    request_id BIGINT PRIMARY KEY REFERENCES federation_follow_requests(id),
    activity_id TEXT NOT NULL UNIQUE,
    payload TEXT NOT NULL,
    inbox TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'sending', 'delivered', 'failed')),
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_http_status INTEGER CHECK (last_http_status BETWEEN 100 AND 599),
    next_attempt_at TIMESTAMP NOT NULL DEFAULT (now() AT TIME ZONE 'UTC'),
    lease_until TIMESTAMP,
    claim_token UUID,
    completed_at TIMESTAMP,
    CHECK ((status = 'sending' AND lease_until IS NOT NULL AND claim_token IS NOT NULL)
        OR (status <> 'sending' AND lease_until IS NULL AND claim_token IS NULL)),
    CHECK ((status IN ('delivered', 'failed') AND completed_at IS NOT NULL)
        OR (status IN ('pending', 'sending') AND completed_at IS NULL))
);
CREATE INDEX federation_follow_responses_due ON federation_follow_responses(next_attempt_at)
    WHERE status IN ('pending', 'sending');
