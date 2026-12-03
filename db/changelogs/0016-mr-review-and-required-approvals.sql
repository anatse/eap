--liquibase formatted sql

-- Phase 2 (P2-5, `P2-T4`, `ARCHITECTURE.md` §4.4's ER sketch:
-- `MERGE_REQUEST ||--o{ MR_REVIEW : has`, `USER ||--o{ MR_REVIEW :
-- submits`). Two independent changes, one changeset each:
--
-- `mr_review`: one row per (merge_request, reviewer) -- a reviewer's
-- later review supersedes their own earlier one (GitHub's own semantics:
-- your last word is the one that counts), enforced by
-- `UNIQUE(mr_id, reviewer_subject)` and an upsert
-- (`crates/metadata::mr_review`), not a new row per submission. `state`
-- is `approved` or `changes_requested` -- `commented` (a review with no
-- opinion on mergeability) is a real GitHub concept this task's DoD
-- ("required-approval-count enforcement") doesn't need, so it isn't
-- built.
--
-- `branch_protection.required_approvals`: the "configured minimum" the
-- task's own DoD names ("an MR with fewer than the configured minimum
-- cannot merge"). Added to `branch_protection` rather than a new table --
-- it is squarely "what can they do to this ref" policy, the same class
-- `block_direct_push`/`block_force_push` already are. Default 0 (no
-- requirement) so every existing rule's behavior is unchanged.
--
-- **What this migration does NOT wire up: actual merge-blocking.** Per
-- this task's own DoD, counting/comparing against `required_approvals` is
-- P2-5's job; refusing to merge when the count is too low is P2-9's
-- Merge Gate, which reads both this column and `mr_review` together with
-- Check Run state -- not a separate enforcement path here.

--changeset ai-author:0016-mr-review-table
CREATE TABLE mr_review (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    mr_id UUID NOT NULL REFERENCES merge_request(id) ON DELETE CASCADE,
    reviewer_subject TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('approved', 'changes_requested')),
    submitted_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (mr_id, reviewer_subject)
);

CREATE INDEX mr_review_mr_id_idx ON mr_review (mr_id);

--rollback DROP INDEX mr_review_mr_id_idx;
--rollback DROP TABLE mr_review;

--changeset ai-author:0016-branch-protection-required-approvals
ALTER TABLE branch_protection ADD COLUMN required_approvals INT NOT NULL DEFAULT 0;

--rollback ALTER TABLE branch_protection DROP COLUMN required_approvals;
