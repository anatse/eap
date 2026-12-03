-- MVP AI Programming task 4.1: one durable adoption boundary for a
-- human-approved, merged proposal version.  The unique spec_change_id is
-- the concurrency boundary: redelivery cannot create a second plan.
--changeset ai-author:0130-spec-execution-plan
CREATE TABLE spec_execution_plan (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    spec_change_id UUID NOT NULL REFERENCES spec_change(id) ON DELETE CASCADE,
    proposal_merge_request_id UUID NOT NULL REFERENCES merge_request(id) ON DELETE RESTRICT,
    approved_intent_sha TEXT NOT NULL,
    approved_spec_sha TEXT NOT NULL,
    approved_proposal_commit_sha TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (spec_change_id)
);

CREATE INDEX spec_execution_plan_proposal_mr_idx
    ON spec_execution_plan (proposal_merge_request_id);

--rollback DROP INDEX spec_execution_plan_proposal_mr_idx;
--rollback DROP TABLE spec_execution_plan;
