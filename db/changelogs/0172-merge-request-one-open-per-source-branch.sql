--liquibase formatted sql

-- At most one open merge request per source branch, whatever its target. Open duplicates that already exist
-- are closed first, keeping the earliest of each branch, so the index can be built.
--changeset ai-author:0172-merge-request-one-open-per-source-branch
UPDATE merge_request SET status = 'closed', closed_at = now(), updated_at = now()
WHERE status = 'open' AND id IN (
    SELECT id FROM (
        SELECT id, row_number() OVER (PARTITION BY source_repo_id, source_branch ORDER BY created_at ASC, id ASC) AS rank
        FROM merge_request WHERE status = 'open'
    ) ranked WHERE rank > 1
);

CREATE UNIQUE INDEX merge_request_one_open_per_source_idx ON merge_request (source_repo_id, source_branch) WHERE status = 'open';

--rollback DROP INDEX merge_request_one_open_per_source_idx;
