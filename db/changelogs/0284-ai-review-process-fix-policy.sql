--liquibase formatted sql

--changeset ai-author:0284-ai-review-process-fix-policy splitStatements:false
CREATE FUNCTION ai_review_selected_process(repository_id UUID, mr_tags TEXT[])
RETURNS TABLE(process_id UUID, process_version INTEGER, selected_tag TEXT)
LANGUAGE SQL STABLE AS $$
    SELECT process.id, process.version, candidate.tag
    FROM repository repo
    JOIN organization owner ON owner.id = repo.org_id
    JOIN ai_review_process process ON process.repo_id = repo.id OR process.org_id IS NOT NULL
    LEFT JOIN organization scope ON scope.id = process.org_id
    CROSS JOIN unnest(mr_tags) AS candidate(tag)
    WHERE repo.id = repository_id
      AND (process.repo_id = repo.id OR scope.path @> owner.path)
      AND (process.tag = candidate.tag OR
          (right(process.tag, 1) = '*' AND length(process.tag) > 1
           AND starts_with(candidate.tag, left(process.tag, -1))))
    ORDER BY (process.tag = candidate.tag) DESC, octet_length(process.tag) DESC,
        (process.repo_id IS NOT NULL) DESC, nlevel(scope.path) DESC NULLS FIRST,
        candidate.tag COLLATE "C", process.tag COLLATE "C"
    LIMIT 1
$$;

CREATE FUNCTION ai_review_current_process_policy(
    repository_id UUID, mr_tags TEXT[], expected_id UUID, expected_version INTEGER, expected_tag TEXT
) RETURNS JSONB LANGUAGE SQL STABLE STRICT AS $$
    SELECT history.config->'policy'
    FROM ai_review_selected_process(repository_id, mr_tags) selected
    JOIN ai_review_process_history history
      ON history.process_id = selected.process_id AND history.version = selected.process_version
    WHERE selected.process_id = expected_id AND selected.process_version = expected_version
      AND selected.selected_tag = expected_tag
$$;

-- Keep inherited configuration local. A disabled legacy rule may keep categories
-- for later editing, but can never enable follow-up during migration.
WITH effective AS (
    SELECT DISTINCT ON (repo.id, process.tag)
        repo.id AS repo_id, process.id AS process_id, process.repo_id IS NOT NULL AS local,
        process.tag, process.stages, process.tree, process.supervisor_profile_id,
        history.config, rule.enabled AND rule.follow_up_tasks AS follow_up_tasks,
        rule.auto_fix_categories
    FROM ai_review_rule rule
    JOIN repository repo ON repo.id = rule.repo_id
    JOIN organization owner ON owner.id = repo.org_id
    JOIN ai_review_process process ON process.repo_id = repo.id OR process.org_id IS NOT NULL
    LEFT JOIN organization scope ON scope.id = process.org_id
    JOIN ai_review_process_history history ON history.process_id = process.id AND history.version = process.version
    WHERE rule.trigger_mode = 'tags' AND (rule.follow_up_tasks OR cardinality(rule.auto_fix_categories) > 0)
      AND (process.repo_id = repo.id OR scope.path @> owner.path)
    ORDER BY repo.id, process.tag, (process.repo_id IS NOT NULL) DESC, nlevel(scope.path) DESC NULLS FIRST
), existing AS (
    UPDATE ai_review_process process
    SET version = process.version + 1, updated_by = 'migration:0284', updated_at = now()
    FROM effective
    WHERE effective.local AND process.id = effective.process_id
    RETURNING process.id, process.version, process.repo_id, process.tag
), inherited AS (
    INSERT INTO ai_review_process (id, repo_id, tag, stages, tree, supervisor_profile_id, updated_by)
    SELECT gen_random_uuid(), repo_id, tag, stages, tree, supervisor_profile_id, 'migration:0284'
    FROM effective WHERE NOT local
    RETURNING id, version, repo_id, tag
), migrated AS (
    SELECT * FROM existing UNION ALL SELECT * FROM inherited
)
INSERT INTO ai_review_process_history (process_id, version, config, changed_by)
SELECT migrated.id, migrated.version, effective.config || jsonb_build_object(
    'org_id', NULL, 'repo_id', migrated.repo_id, 'policy', jsonb_build_object(
        'follow_up_tasks', effective.follow_up_tasks, 'auto_fix_categories', effective.auto_fix_categories
    )
), 'migration:0284'
FROM migrated JOIN effective USING (repo_id, tag);
