--liquibase formatted sql

-- Phase 1 (P1-14, `P1-T9`): outbound webhook delivery (`ARCHITECTURE.md`
-- §4.2a). `webhook_config` is what an admin registers ("any URL registered
-- against a repository"); `webhook_delivery` is the admin-visible delivery
-- log the DoD asks for, one row per (webhook, event) attempt-history.
--
-- **The HMAC signing secret is a `SecretStore` handle (`secret_id`), not a
-- plaintext column** -- the first real consumer of P1-11's `SecretStore`,
-- which named exactly this ("mirror/webhook creds") as its motivating use
-- case ahead of having one. `apps/server::webhooks` owns both tables
-- directly, the same convention P1-11/P1-13 already settled for
-- `secret`/`audit_event` (a domain-specific table, not routed through
-- `metadata`).
--
-- `webhook_delivery`'s natural key is `(webhook_config_id, repo, ref_name,
-- old_oid, new_oid)` -- the same four fields `RepositoryUpdated` (and
-- `outbox`, `db/changelogs/0003-outbox.sql`) already treat as identifying
-- one real push event -- so a retried delivery attempt (the DLQ wrapper's
-- own bounded retry, P1-12) upserts the *same* row rather than creating a
-- new one, which is what makes "how many times has this actually been
-- attempted, and is it delivered yet" answerable by reading one row, not
-- summing across several.

--changeset ai-author:0014-webhook-config-table
CREATE TABLE webhook_config (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    url TEXT NOT NULL,
    secret_id UUID NOT NULL REFERENCES secret(id),
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX webhook_config_repo_id_idx ON webhook_config (repo_id);

--rollback DROP INDEX webhook_config_repo_id_idx;
--rollback DROP TABLE webhook_config;

--changeset ai-author:0014-webhook-delivery-table
CREATE TABLE webhook_delivery (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    webhook_config_id UUID NOT NULL REFERENCES webhook_config(id) ON DELETE CASCADE,
    repo TEXT NOT NULL,
    ref_name TEXT NOT NULL,
    old_oid TEXT NOT NULL,
    new_oid TEXT NOT NULL,
    -- pending -> delivered, or pending -> dead_lettered once the DLQ
    -- wrapper's own bounded retry (P1-12) is exhausted.
    status TEXT NOT NULL DEFAULT 'pending' CHECK (status IN ('pending', 'delivered', 'dead_lettered')),
    attempt_count INT NOT NULL DEFAULT 0,
    last_error TEXT,
    delivered_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (webhook_config_id, repo, ref_name, old_oid, new_oid)
);

CREATE INDEX webhook_delivery_config_created_idx ON webhook_delivery (webhook_config_id, created_at DESC);

--rollback DROP INDEX webhook_delivery_config_created_idx;
--rollback DROP TABLE webhook_delivery;
