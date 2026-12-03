--liquibase formatted sql

-- Phase 8, 8e-7 (`tasks/architecture-model-8e-correction.md` §2 defect 4,
-- §1.6, §5.1).
--
-- `deployment_endpoint`: `deployment_unit.address`'s own limit was one
-- address per `(element, environment)` -- real components expose several
-- simultaneous endpoints (`http`, `mtls`, `mq`, `db`, ...), each its own
-- row, `name` carrying the endpoint's own name (the extraction rule's
-- `endpoint` named capture, `8e-5`). `deployment_unit.address` itself
-- stays exactly as-is (already nullable, already deprecated-by-implication
-- once this table exists) -- dropping it is a follow-up, not this row's
-- job, matching the correction doc's own §5.1 phasing.
--
-- `config_key`: keys and digests only, *never* values -- exactly what a
-- key-set identity check (`8f-1`) needs and exactly what plan §10.1
-- permits. One row per `(source_id, key)` -- the same granularity
-- `layers.rs`'s own per-layer flattening already produces (multiple
-- files within one source collapse to one effective value per key
-- before this table is ever populated; detecting a duplicate *within*
-- one source's own files is a point-in-time check `8f-1` makes from the
-- transient per-import data, not something this table needs to carry
-- forward). `source_id` cascades: a `config_key` row has no identity of
-- its own independent of the source it came from.

--changeset ai-author:0054-deployment-endpoint
CREATE TABLE deployment_endpoint (
    id UUID PRIMARY KEY,
    element_id UUID NOT NULL REFERENCES arch_element(id) ON DELETE CASCADE,
    environment_id UUID NOT NULL REFERENCES environment(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    address TEXT NOT NULL,
    source_id UUID REFERENCES environment_source(id) ON DELETE SET NULL,
    UNIQUE (element_id, environment_id, name)
);

CREATE INDEX deployment_endpoint_environment_id_idx ON deployment_endpoint (environment_id);

--rollback DROP TABLE deployment_endpoint;

--changeset ai-author:0054-config-key
CREATE TABLE config_key (
    id UUID PRIMARY KEY,
    environment_id UUID NOT NULL REFERENCES environment(id) ON DELETE CASCADE,
    source_id UUID NOT NULL REFERENCES environment_source(id) ON DELETE CASCADE,
    element_id UUID REFERENCES arch_element(id) ON DELETE CASCADE,
    key TEXT NOT NULL,
    value_digest TEXT NOT NULL,
    layer_index INT NOT NULL,
    UNIQUE (source_id, key)
);

CREATE INDEX config_key_environment_id_idx ON config_key (environment_id);

--rollback DROP TABLE config_key;
