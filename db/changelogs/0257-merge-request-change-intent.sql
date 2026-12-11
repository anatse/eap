--liquibase formatted sql

--changeset ai-author:0257-merge-request-change-intent
-- The optional intent is immutable after creation so AI review conditions
-- always read a durable, retry-stable value from PostgreSQL.
ALTER TABLE merge_request ADD COLUMN change_intent TEXT;

--rollback ALTER TABLE merge_request DROP COLUMN change_intent;
