-- CAG REQ-CAG-001/006 (owner review 2026-12-10, §2): a substantive authorization is bound
-- to ALL the significant evaluation coordinates, not just the head — a changed target base,
-- target branch or accepted baseline invalidates it exactly like a moved head. Empty
-- strings never match a real pin, so pre-0261 rows (if any existed) authorize nothing.
ALTER TABLE required_scenario_authorization ADD COLUMN target_base_sha TEXT NOT NULL DEFAULT '';
ALTER TABLE required_scenario_authorization ADD COLUMN target_branch TEXT NOT NULL DEFAULT '';
ALTER TABLE required_scenario_authorization ADD COLUMN baseline_sha TEXT NOT NULL DEFAULT '';
--rollback ALTER TABLE required_scenario_authorization DROP COLUMN baseline_sha;
--rollback ALTER TABLE required_scenario_authorization DROP COLUMN target_branch;
--rollback ALTER TABLE required_scenario_authorization DROP COLUMN target_base_sha;
