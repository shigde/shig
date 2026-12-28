-- Refuse rollback if decisions exist: do not discard administrator decisions.
ALTER TABLE federation_follow_requests
    DROP CONSTRAINT federation_follow_requests_decision_check,
    DROP CONSTRAINT federation_follow_requests_status_check,
    ADD CONSTRAINT federation_follow_requests_status_check CHECK (status = 'pending'),
    DROP COLUMN decided_by_user_id,
    DROP COLUMN decided_at;

DROP INDEX federation_follow_requests_pending;
