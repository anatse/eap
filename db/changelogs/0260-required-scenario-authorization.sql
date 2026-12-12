-- CAG REQ-CAG-006 (design D7): the substantive human authorization that alone may lift a
-- removed/downgraded accepted required scenario. A row IS the provenance fact design D7
-- names: who authorized it, why (rationale), the exact canonical scenario id, the
-- operation, and the pinned candidate SHA it was granted against — so a later head, a
-- different scenario, or a plain MR approval lifts nothing. One row per (merge request,
-- canonical scenario, operation); a re-authorization on a moved head is a new row.
CREATE TABLE required_scenario_authorization (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    merge_request_id UUID NOT NULL,
    candidate_sha TEXT NOT NULL,
    canonical_scenario_id TEXT NOT NULL,
    operation TEXT NOT NULL CHECK (operation IN ('removed', 'downgraded')),
    rationale TEXT NOT NULL,
    authorized_by TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (merge_request_id, canonical_scenario_id, operation, candidate_sha)
);
CREATE INDEX required_scenario_authorization_mr_idx
    ON required_scenario_authorization (merge_request_id, candidate_sha);
--rollback DROP TABLE required_scenario_authorization;
