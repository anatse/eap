--liquibase formatted sql

-- Phase 8, 8d-4a. `l2::evaluate`'s own `ConfigReference` fact ("this
-- element's config points at this address") had no producer anywhere in
-- this codebase until now -- `8c-3`'s inventory format only ever modeled
-- an element's own *inbound* address (`deployment_unit.address`), never
-- what its config points *at*. `deployment_reference` is that missing
-- fact, one row per (element, environment, referenced address) --
-- deliberately its own table, not a column on `deployment_unit`: one
-- element's config can reference several other addresses on the same
-- stand (plan §4's own worked example, `LEDGER_URL`/`CACHE_URL`/... all
-- in `Billing`'s own config at once), a genuine one-to-many a single
-- column can't hold.
--
-- Already-normalized on the way in (`8c-1`'s `normalize_address`, the
-- same boundary `deployment_unit.address` itself already goes through)
-- -- never raw config content, same §10.1 discipline.

--changeset ai-author:0050-deployment-reference
CREATE TABLE deployment_reference (
    id UUID PRIMARY KEY,
    element_id UUID NOT NULL REFERENCES arch_element(id) ON DELETE CASCADE,
    environment_id UUID NOT NULL REFERENCES environment(id) ON DELETE CASCADE,
    address TEXT NOT NULL
);

CREATE INDEX deployment_reference_environment_id_idx ON deployment_reference (environment_id);
CREATE INDEX deployment_reference_element_id_idx ON deployment_reference (element_id);

--rollback DROP TABLE deployment_reference;
