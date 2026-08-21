--liquibase formatted sql

-- NF-41 (`tasks/new_features_plan.md` §5.3's own gate note): "ship the
-- conservative schema now regardless of the policy answer" -- the real
-- "does an agent's review count as approval" policy decision stays
-- unmade (gated on a real product-owner call, not an implementation
-- question), but the two columns any eventual answer needs are added
-- now, so the day that decision lands, no schema migration blocks it.
--
-- `mr_review.author_kind` mirrors `agent_provenance.token_kind`'s own
-- two values (`human`/`agent`) -- NOT a foreign key or a shared enum
-- with it (`crates/metadata` cannot depend on `crates/auth`, the reverse
-- of the one real dependency direction between them today), just the
-- identical vocabulary recorded independently at review-submission
-- time. Defaults to `human`, a truthful backfill: every pre-existing
-- review is `human` in practice, and the REST review route has no
-- kind-aware auth path yet (a real, separate, named follow-up -- see
-- `apps/server::merge_requests::submit_review`'s own doc).
--
-- `branch_protection.required_human_approvals` is `required_approvals`'s
-- own sibling, the identical "add the column and the route field now,
-- enforce later" precedent that column's own migration already set
-- (`0016-mr-review-and-required-approvals.sql`, `branch_protection.rs`'s
-- own doc: "Counting/comparing is P2-5's job; actually refusing to merge
-- below it is ... the Merge Gate, not this route"). Defaults to `0` --
-- inert until a future task teaches `merge_gate`/
-- `required_approvals_satisfied` to consult it, identical to how
-- `required_approvals` itself shipped inert before that consumer
-- existed.

--changeset ai-author:0042-review-author-kind-and-required-human-approvals
ALTER TABLE mr_review ADD COLUMN author_kind TEXT NOT NULL DEFAULT 'human' CHECK (author_kind IN ('human', 'agent'));
ALTER TABLE branch_protection ADD COLUMN required_human_approvals INT NOT NULL DEFAULT 0;

--rollback ALTER TABLE branch_protection DROP COLUMN required_human_approvals;
--rollback ALTER TABLE mr_review DROP COLUMN author_kind;
