--liquibase formatted sql

-- Phase FIX (PFIX-7): the per-repository write lease -- the arbitration half
-- of Finding 1 (ARCHITECTURE.md §3.3/§4.3).
--
-- Why this exists: while transport rides the git binary, receive-pack CASes
-- refs itself on disk. Relying on that being correct across nodes would mean
-- relying on O_CREAT|O_EXCL being atomic on a shared filesystem -- historically
-- unreliable on NFS and absent entirely on S3-as-filesystem mounts, where refs
-- would corrupt silently. So we do not let two writers race: a node claims this
-- lease before touching a repository, and a second node pushing to the same
-- repository waits.
--
-- Generic on purpose (`job_kind`): §4.3 already defines this claim-and-lease
-- pattern for gc/repack and mirror scheduling. Push is a third user of the same
-- primitive rather than a fourth coordination subsystem.
--
-- (repo_id, job_kind) as PK puts repo_id in the leading position, per §4.12's
-- shard-key rule -- this is a hot table on the write path.
--
-- expires_at is the crash-safety net, not the normal release path: a holder
-- releases explicitly when it finishes, and the expiry only matters if the
-- node died mid-push. Without it a crashed node would block a repository
-- forever.

--changeset ai-author:0005-job-lease
CREATE TABLE job_lease (
    repo_id UUID NOT NULL,
    job_kind TEXT NOT NULL,
    holder_node TEXT NOT NULL,
    acquired_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    expires_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (repo_id, job_kind)
);

-- The reaper/diagnostic query: which leases are live right now.
CREATE INDEX job_lease_expires_at_idx ON job_lease (expires_at);

--rollback DROP TABLE job_lease;
