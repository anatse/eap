--liquibase formatted sql

-- Phase 3 (P3-4, P3-T4): the cluster-service's own membership table --
-- "each `server` process self-registers/heartbeats" (this file's task
-- table row). No separate "leave" state: a node is considered live
-- while `last_heartbeat_at` is recent and gone once it's stale, whether
-- it left cleanly or was killed outright -- the chaos test this task
-- exists to pass ("kill a node under load") never gets a graceful
-- shutdown hook to run anyway, so a design that only detects death via
-- staleness is the one that actually matches the real failure mode,
-- not a simplification that skips it.
--
-- `node_id TEXT PRIMARY KEY`: reuses `AppState::node_id` exactly (a
-- fresh UUID string per process start, PFIX-7) rather than inventing a
-- second identity -- a restarted node is already a different holder as
-- far as `job_lease` is concerned, and it's the same "different
-- identity" here too.
--
-- No `bind_addr`/routing columns: this phase's DoD is membership
-- tracking + a chaos test proving failover needs no manual
-- intervention, not a gateway/proxy that routes by address -- see
-- `apps/server::cluster_membership`'s own module doc.

--changeset ai-author:0022-cluster-node
CREATE TABLE cluster_node (
    node_id TEXT PRIMARY KEY,
    joined_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    last_heartbeat_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- The membership query's own access path: "every node heartbeated
-- recently enough."
CREATE INDEX cluster_node_last_heartbeat_at_idx ON cluster_node (last_heartbeat_at);

--rollback DROP TABLE cluster_node;
