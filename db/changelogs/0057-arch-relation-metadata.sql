--liquibase formatted sql

-- Hand-authored relation metadata (real user feedback on the live
-- architecture UI: the model showed only structural relations with no
-- protocol/port/"what data flows"). Same pattern `kind` already
-- established -- free text, optional, never derived from real
-- inventory (a real config file has no field that says what a
-- connection is *for*; that's an architect's own documentation intent,
-- authored the same way `kind` already is, through the existing
-- architecture.yaml editor). All nullable, no backfill needed -- the
-- same "column now, real data later" shape `0056`'s own
-- `blocking_kinds` already used.

--changeset ai-author:0057-arch-relation-metadata
ALTER TABLE arch_relation ADD COLUMN protocol TEXT;
ALTER TABLE arch_relation ADD COLUMN port TEXT;
ALTER TABLE arch_relation ADD COLUMN data TEXT;

--rollback ALTER TABLE arch_relation DROP COLUMN protocol;
--rollback ALTER TABLE arch_relation DROP COLUMN port;
--rollback ALTER TABLE arch_relation DROP COLUMN data;
