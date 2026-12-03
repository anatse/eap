--liquibase formatted sql

--changeset ai-author:0228-agent-run-reference-merge-request
-- A run of the context A/B sample (context-ab-eval 2.2, REQ-CAB-002) names the merge request that solved its task. The
-- compiled context of that run leaves out the sources of that merge request. NULL is an ordinary run.
ALTER TABLE agent_run
    ADD COLUMN reference_merge_request_id UUID NULL REFERENCES merge_request(id);

--rollback ALTER TABLE agent_run DROP COLUMN reference_merge_request_id;
