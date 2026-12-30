-- Preserve legacy text while enforcing the new limits on inserts and updates.
ALTER TABLE channels
    ADD CONSTRAINT channels_description_length CHECK (char_length(description) <= 1000) NOT VALID,
    ADD CONSTRAINT channels_support_length CHECK (char_length(support) <= 1000) NOT VALID;
