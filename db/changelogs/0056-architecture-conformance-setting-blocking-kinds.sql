--liquibase formatted sql

-- Phase 8, 8e-7 (`tasks/architecture-model-8e-correction.md` §5.1),
-- ahead of `8f-2`'s own per-kind blocking. `NULL` means "every kind
-- blocks when the existing `blocking` boolean is on" -- the same value
-- `0051`'s own absent-row default already established, applied one
-- level deeper so existing rows change no behavior the day this column
-- appears.

--changeset ai-author:0056-architecture-conformance-setting-blocking-kinds
ALTER TABLE architecture_conformance_setting ADD COLUMN blocking_kinds TEXT[];

--rollback ALTER TABLE architecture_conformance_setting DROP COLUMN blocking_kinds;
