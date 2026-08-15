--liquibase formatted sql

-- Phase 4 (P4-2, `ARCHITECTURE.md` §4.5): an optional WASM payload
-- transform on a webhook. `transform_wasm` holds the compiled/compilable
-- module bytes directly on the `webhook_config` row -- there's no separate
-- plugin-registry table yet (no second real caller to design one around,
-- per `crates/plugin`'s own "don't invent an ABI speculatively" doc), so
-- one nullable column is the whole schema change: `NULL` means "deliver
-- the raw payload," same as today; non-NULL means "run it through this
-- module first."

--changeset ai-author:0023-webhook-config-transform-wasm
ALTER TABLE webhook_config ADD COLUMN transform_wasm BYTEA;

--rollback ALTER TABLE webhook_config DROP COLUMN transform_wasm;
