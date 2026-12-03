--liquibase formatted sql

-- NF-13 (`tasks/new_features_plan.md` §3.5): corrects `new_features.md`
-- §2's "the backend is complete" -- `webhook_delivery` has never recorded
-- anything about the real HTTP response a receiver sent back, only a
-- free-text `last_error` string on failure and nothing at all on
-- success. An admin debugging "why didn't my receiver see this push"
-- had no way to tell "we never even reached it" from "it answered 500"
-- from "it answered 200 with a body explaining why it still rejected
-- the payload."

--changeset ai-author:0035-webhook-delivery-response
ALTER TABLE webhook_delivery ADD COLUMN response_status INT;
ALTER TABLE webhook_delivery ADD COLUMN response_body TEXT;

--rollback ALTER TABLE webhook_delivery DROP COLUMN response_body;
--rollback ALTER TABLE webhook_delivery DROP COLUMN response_status;
