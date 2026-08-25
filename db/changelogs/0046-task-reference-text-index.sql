--liquibase formatted sql

-- "Наброски" idea #4 (`tasks/impr_and_errors.md`): a real, indexed backing
-- for `TaskReferenceRepository::list_references_by_text`'s new reverse
-- lookup (`WHERE repo_id = $1 AND reference_text = $2`) -- the existing
-- `task_reference_repo_sha_idx` (`repo_id, sha`) doesn't cover it; without
-- this, the query would be a full scan of every task_reference row for a
-- repo. `reference_text` after `repo_id` (not before) matches this query's
-- own predicate order, same reasoning `repository_org_id_path_key` already
-- used for `list_repository_ids_by_org`.

--changeset ai-author:0046-task-reference-text-index
CREATE INDEX task_reference_repo_text_idx ON task_reference (repo_id, reference_text);

--rollback DROP INDEX task_reference_repo_text_idx;
