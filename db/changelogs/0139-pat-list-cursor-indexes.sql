--liquibase formatted sql

--changeset ai-author:0139-pat-list-cursor-indexes
CREATE INDEX personal_access_token_subject_created_id_idx
    ON personal_access_token (subject, created_at DESC, id DESC);

CREATE INDEX personal_access_token_run_subject_created_id_idx
    ON personal_access_token (subject, created_at DESC, id DESC)
    WHERE agent_run_id IS NOT NULL;

--rollback DROP INDEX personal_access_token_run_subject_created_id_idx;
--rollback DROP INDEX personal_access_token_subject_created_id_idx;
