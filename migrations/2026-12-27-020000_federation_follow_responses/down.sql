-- Do not silently drop queued or completed responses.
DO $$ BEGIN
    IF EXISTS (SELECT 1 FROM federation_follow_responses) THEN
        RAISE EXCEPTION 'Cannot remove Follow response storage while responses exist';
    END IF;
END $$;
DROP TABLE federation_follow_responses;
