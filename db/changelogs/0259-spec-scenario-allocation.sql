-- CAG REQ-CAG-003 (design D3): the recorded provisional -> allocated scenario identity mapping. This is what makes the
-- continuity real for consumers: a scenario first seen under its provisional id resolves to the stable token once one is
-- allocated, so historical evidence keeps pointing at the same scenario. Rows are recorded on import, never deleted.
CREATE TABLE spec_scenario_allocation (
    repo_id UUID NOT NULL,
    provisional TEXT NOT NULL,
    allocated TEXT NOT NULL,
    PRIMARY KEY (repo_id, provisional)
);
