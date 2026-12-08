-- CAG REQ-CAG-003 (design D3): persist a stable scenario identity.
-- Historical rows keep the empty default and are resolved to their deterministic provisional id on read, so the
-- migration never rewrites an existing scenario's identity; a body edit cannot change the stored/allocated token.
ALTER TABLE spec_scenario ADD COLUMN scenario_id TEXT NOT NULL DEFAULT '';
