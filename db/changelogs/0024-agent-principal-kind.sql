--liquibase formatted sql

-- Phase 7 (7A, `ARCHITECTURE.md` §4.13): "Agents are first-class
-- principals in the existing auth model... a distinct principal *kind*."
-- `kind` is the one new thing an agent identity needs -- the token
-- mechanism itself (`auth::pat`) is already shared and already supports
-- capability-scoped, short-lived tokens (`expires_at` already existed
-- before this phase). Every existing PAT (and every existing caller of
-- `auth::pat::create`/`verify`) keeps working unchanged: `DEFAULT
-- 'human'` means this column is invisible to any code that doesn't ask
-- for it.

--changeset ai-author:0024-personal-access-token-kind
ALTER TABLE personal_access_token ADD COLUMN kind TEXT NOT NULL DEFAULT 'human' CHECK (kind IN ('human', 'agent'));

--rollback ALTER TABLE personal_access_token DROP COLUMN kind;
