-- Keep optional repository attribution referential when it is present.
-- The event may refer to a source repository, while the run itself is
-- already protected by its own agent_run -> repository foreign key.
--liquibase formatted sql

--changeset ai-author:0084-agent-run-feedback-event-fk
ALTER TABLE agent_run_feedback_event
    ADD CONSTRAINT agent_run_feedback_event_repo_fk
    FOREIGN KEY (repo_id) REFERENCES repository(id) ON DELETE SET NULL;

--rollback ALTER TABLE agent_run_feedback_event DROP CONSTRAINT agent_run_feedback_event_repo_fk;
