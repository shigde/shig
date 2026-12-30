-- Existing text remains untouched. NOT VALID avoids rejecting legacy rows;
-- PostgreSQL still enforces these limits for all new and updated rows.
ALTER TABLE streams
    ADD CONSTRAINT streams_title_length CHECK (char_length(title) <= 120) NOT VALID,
    ADD CONSTRAINT streams_description_length CHECK (char_length(description) <= 10000) NOT VALID,
    ADD CONSTRAINT streams_support_length CHECK (char_length(support) <= 1000) NOT VALID;
