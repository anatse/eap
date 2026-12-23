-- intent-to-delivery-short-path (REQ-ITD-001, review round 3): the proposal
-- request durably names the exact approved intent/spec pair it was made on.
-- Without it, a version published AFTER the request silently rebinds the
-- worker's context to a pair nobody approved for that request. Rows from
-- before the column existed keep NULL and fall back to the session's pair.
ALTER TABLE conversation_proposal_request
    ADD COLUMN intent_sha TEXT,
    ADD COLUMN spec_sha TEXT;

--rollback ALTER TABLE conversation_proposal_request DROP COLUMN spec_sha, DROP COLUMN intent_sha;
