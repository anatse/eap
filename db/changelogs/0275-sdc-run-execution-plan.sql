-- An attempt keeps the approved plan it started with; a retry inherits that exact plan.
--changeset codex:0275-sdc-run-execution-plan
ALTER TABLE agent_run
    ADD COLUMN execution_plan_id UUID REFERENCES spec_execution_plan(id) ON DELETE RESTRICT;

CREATE INDEX agent_run_execution_plan_idx ON agent_run (execution_plan_id) WHERE execution_plan_id IS NOT NULL;

UPDATE agent_run run
SET execution_plan_id = (
    SELECT candidate.id
    FROM spec_execution_plan candidate
    WHERE candidate.spec_change_id = COALESCE(
              run.spec_change_id,
              (SELECT change.spec_change_id FROM repository_change change WHERE change.id = run.repository_change_id)
          )
      AND candidate.approved_proposal_commit_sha = pack.manifest #>> '{authoritative,change,source_sha}'
    ORDER BY candidate.version DESC
    LIMIT 1
)
FROM context_pack pack
WHERE pack.run_id = run.id
  AND run.execution_plan_id IS NULL
  AND pack.manifest #>> '{authoritative,change,source_sha}' IS NOT NULL
  AND EXISTS (
      SELECT 1
      FROM spec_execution_plan candidate
      WHERE candidate.spec_change_id = COALESCE(
                run.spec_change_id,
                (SELECT change.spec_change_id FROM repository_change change WHERE change.id = run.repository_change_id)
            )
        AND candidate.approved_proposal_commit_sha = pack.manifest #>> '{authoritative,change,source_sha}'
  );

--rollback DROP INDEX agent_run_execution_plan_idx;
--rollback ALTER TABLE agent_run DROP COLUMN execution_plan_id;
