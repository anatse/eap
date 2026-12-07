--liquibase formatted sql

--changeset ai-author:0257-proposal-adoption-work-queue
CREATE TABLE proposal_adoption_work (
    merge_request_id UUID PRIMARY KEY REFERENCES merge_request(id) ON DELETE CASCADE,
    repo_id UUID NOT NULL REFERENCES repository(id) ON DELETE CASCADE,
    session_id UUID NOT NULL REFERENCES conversation_session(id) ON DELETE CASCADE,
    spec_change_id UUID NOT NULL REFERENCES spec_change(id) ON DELETE CASCADE,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending', 'processing', 'blocked', 'completed')),
    due_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    lease_until TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX proposal_adoption_work_due_idx
    ON proposal_adoption_work (due_at, lease_until, merge_request_id)
    WHERE state IN ('pending', 'processing');
CREATE INDEX proposal_adoption_work_session_blocked_idx
    ON proposal_adoption_work (session_id, merge_request_id)
    WHERE state = 'blocked';
CREATE INDEX proposal_adoption_work_change_blocked_idx
    ON proposal_adoption_work (spec_change_id, merge_request_id)
    WHERE state = 'blocked';

INSERT INTO proposal_adoption_work (merge_request_id, repo_id, session_id, spec_change_id)
SELECT mr.id, cs.repo_id, cs.id, sc.id
FROM merge_request mr
JOIN LATERAL (
    SELECT ce.session_id, ce.payload
    FROM conversation_event ce
    WHERE ce.payload->>'merge_request_id' = mr.id::text
      AND ce.kind = 'provenance'
      AND ce.payload->>'action' IN ('proposal_created', 'proposal_updated')
      AND ce.payload->>'session_id' IS NOT NULL
    ORDER BY ce.sequence DESC
    LIMIT 1
) proposal ON true
JOIN conversation_session cs ON cs.id = proposal.session_id
    AND proposal.payload->>'session_id' = cs.id::text
JOIN spec_change sc ON sc.repo_id = cs.repo_id
    AND sc.slug = COALESCE(proposal.payload->>'change_slug', substring(proposal.payload->>'branch' from '^agent/proposal/[^/]+/([^/]+)'))
WHERE mr.status = 'merged'
  AND mr.source_repo_id = cs.repo_id
  AND mr.target_repo_id = cs.repo_id
  AND mr.source_branch = proposal.payload->>'branch'
  AND EXISTS (
      SELECT 1 FROM conversation_event created
      WHERE created.session_id = cs.id
        AND created.kind = 'provenance'
        AND created.payload->>'merge_request_id' = mr.id::text
        AND created.payload->>'action' = 'proposal_created'
  )
ON CONFLICT (merge_request_id) DO NOTHING;

--rollback DROP INDEX proposal_adoption_work_change_blocked_idx;
--rollback DROP INDEX proposal_adoption_work_session_blocked_idx;
--rollback DROP INDEX proposal_adoption_work_due_idx;
--rollback DROP TABLE proposal_adoption_work;
