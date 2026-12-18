--liquibase formatted sql

--changeset ai-author:0274-sdc-proposal-import-work
ALTER TABLE proposal_adoption_work
    ALTER COLUMN spec_change_id DROP NOT NULL,
    DROP CONSTRAINT proposal_adoption_work_state_check,
    ADD CONSTRAINT proposal_adoption_work_state_check CHECK (
        state IN ('pending', 'processing', 'blocked', 'completed',
                  'import_pending', 'import_processing', 'import_blocked')
    );

CREATE INDEX proposal_adoption_work_import_due_idx
    ON proposal_adoption_work (due_at, lease_until, merge_request_id)
    WHERE state IN ('import_pending', 'import_processing');

-- An inherited proposal is queued before its own change exists. Recover merges
-- recorded while queue insertion still depended on an existing catalog row.
INSERT INTO proposal_adoption_work (merge_request_id, repo_id, session_id, state)
SELECT mr.id, cs.repo_id, cs.id, 'import_pending'
FROM merge_request mr
JOIN LATERAL (
    SELECT ce.session_id, ce.payload
    FROM conversation_event ce
    WHERE ce.kind = 'provenance'
      AND ce.payload->>'merge_request_id' = mr.id::text
      AND ce.payload->>'action' IN ('proposal_created', 'proposal_updated')
    ORDER BY ce.sequence DESC LIMIT 1
) proposal ON true
JOIN conversation_session cs ON cs.id = proposal.session_id
    AND proposal.payload->>'session_id' = cs.id::text
JOIN conversation_event pin ON pin.session_id = cs.id
    AND pin.client_event_id = 'inherited-source:v1'
    AND pin.kind = 'provenance'
    AND pin.payload->>'action' = 'inherited_source_pinned'
WHERE mr.status = 'merged'
  AND mr.source_repo_id = cs.repo_id AND mr.target_repo_id = cs.repo_id
  AND mr.source_branch = proposal.payload->>'branch'
  AND pin.payload->>'target_ref' = 'refs/heads/' || mr.target_branch
  AND EXISTS (
      SELECT 1 FROM conversation_event created
      WHERE created.session_id = cs.id AND created.kind = 'provenance'
        AND created.payload->>'merge_request_id' = mr.id::text
        AND created.payload->>'action' = 'proposal_created'
  )
ON CONFLICT (merge_request_id) DO UPDATE
SET spec_change_id = NULL, state = 'import_pending', lease_until = NULL,
    due_at = now(), attempts = 0, last_error = NULL, updated_at = now();

--rollback DROP INDEX proposal_adoption_work_import_due_idx;
--rollback DELETE FROM proposal_adoption_work WHERE spec_change_id IS NULL OR state IN ('import_pending', 'import_processing', 'import_blocked');
--rollback ALTER TABLE proposal_adoption_work DROP CONSTRAINT proposal_adoption_work_state_check;
--rollback ALTER TABLE proposal_adoption_work ADD CONSTRAINT proposal_adoption_work_state_check CHECK (state IN ('pending', 'processing', 'blocked', 'completed'));
--rollback ALTER TABLE proposal_adoption_work ALTER COLUMN spec_change_id SET NOT NULL;
