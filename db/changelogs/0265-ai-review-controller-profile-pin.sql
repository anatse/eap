--liquibase formatted sql

--changeset ai-author:0265-ai-review-controller-profile-pin
-- The controller catalog identifies profiles by slug. Preserve the exact version already pinned.
UPDATE agent_task AS task
SET skill_tags = (
    SELECT array_agg(
        CASE WHEN tag.value LIKE 'product-process-profile:' || binding.profile_id::text || '@%'
             THEN 'product-process-profile:' || profile.slug || '@' || split_part(tag.value, '@', 2)
             ELSE tag.value
        END ORDER BY tag.ordinality
    )
    FROM unnest(task.skill_tags) WITH ORDINALITY AS tag(value, ordinality)
),
updated_at = now()
FROM ai_review_process_task AS binding
JOIN catalog_entity AS profile ON profile.id = binding.profile_id AND profile.kind = 'profile'
WHERE binding.agent_task_id = task.id
  AND task.status IN ('open', 'blocked', 'in_progress', 'cancelled')
  AND EXISTS (
      SELECT 1 FROM unnest(task.skill_tags) AS tag(value)
      WHERE tag.value LIKE 'product-process-profile:' || binding.profile_id::text || '@%'
  );
