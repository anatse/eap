--liquibase formatted sql

--changeset ai-author:0243-merge-request-tags
ALTER TABLE merge_request ADD COLUMN tags TEXT[] NOT NULL DEFAULT '{}';

--rollback ALTER TABLE merge_request DROP COLUMN tags;
