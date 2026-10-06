--liquibase formatted sql

--changeset ai-author:0184-managed-retry-wait-limit
-- model-limit-continuation 4.3 (REQ-ACI-029): the chain's limit on waiting for the model provider (the smaller of the
-- profile's and the repository's) is known only while the retry is reserved. It is stored on the waiting retry so the
-- task API can say "X of Y seconds waited" without asking the catalog again. NULL on retries that wait for nothing and
-- on rows written before this column existed.
ALTER TABLE managed_job_retry ADD COLUMN wait_limit_seconds INTEGER;

--rollback ALTER TABLE managed_job_retry DROP COLUMN wait_limit_seconds;
