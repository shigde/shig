ALTER TABLE federation_follow_requests
    DROP CONSTRAINT federation_follow_requests_status_check,
    ADD CONSTRAINT federation_follow_requests_status_check
        CHECK (status IN ('pending', 'accepted', 'rejected')),
    ADD COLUMN decided_at TIMESTAMP,
    ADD COLUMN decided_by_user_id INTEGER REFERENCES users(id) ON DELETE SET NULL,
    ADD CONSTRAINT federation_follow_requests_decision_check CHECK (
        (status = 'pending' AND decided_at IS NULL AND decided_by_user_id IS NULL)
        OR (status IN ('accepted', 'rejected') AND decided_at IS NOT NULL)
    );

CREATE INDEX federation_follow_requests_pending
    ON federation_follow_requests (created_at, id) WHERE status = 'pending';
