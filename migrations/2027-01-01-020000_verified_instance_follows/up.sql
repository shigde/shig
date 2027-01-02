ALTER TABLE federation_follow_requests ADD COLUMN verified_instance_inbox TEXT;
ALTER TABLE federation_following ADD COLUMN instance_verified BOOLEAN NOT NULL DEFAULT false;
