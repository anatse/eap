--liquibase formatted sql

-- Cross-architecture review Finding 5 (2026-07-28), resolved 2026-07-29.
-- `outbox` was the one hot write-path table not keyed by `repo_id` --
-- its sibling tables written immediately before and after it in Phase
-- FIX (`0004-ref-read-model.sql`'s `REF`, PK `(repo_id, name)`;
-- `0005-job-lease.sql`'s `JOB_LEASE`, PK `(repo_id, job_kind)`) both call
-- out the §4.12 shard-key rule explicitly; `outbox` was written the same
-- week and simply missed it. `ARCHITECTURE.md` §4.12: "every hot table is
-- keyed by a shard-friendly column... nothing hot is keyed only by a
-- global surrogate that would force cross-shard scatter." `outbox` is
-- written once per ref per push -- by definition hot, on the write path --
-- and was keyed only by a global `gen_random_uuid()` surrogate.
--
-- Fixed while the table is empty in every environment (no repo has ever
-- pushed against it in dev), which is exactly the cheap moment to do this
-- -- P3-T9's shard-readiness audit is specified to *confirm* this
-- invariant already holds, not discover it needs fixing.
--
-- `id` keeps its own column and its `gen_random_uuid()` default -- row
-- identity for `drain_once`'s per-row UPDATE -- it just stops being the
-- sole primary key. `(repo_id, id)` is the new PK: `repo_id` leads (the
-- shard key), `id` still makes each row unique within it. The relay's
-- global "unsent rows, oldest first" scan is unaffected -- it was always
-- a separate index on `created_at`, never the primary key.

--changeset ai-author:0009-outbox-shard-key
ALTER TABLE outbox DROP CONSTRAINT outbox_pkey;
ALTER TABLE outbox ADD PRIMARY KEY (repo_id, id);

--rollback ALTER TABLE outbox DROP CONSTRAINT outbox_pkey;
--rollback ALTER TABLE outbox ADD PRIMARY KEY (id);
