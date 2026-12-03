--liquibase formatted sql

--changeset ai-author:0151-agent-task-budget-unlimited
ALTER TABLE agent_task_budget
    DROP CONSTRAINT agent_task_budget_action_limit_check;

ALTER TABLE agent_task_budget
    ADD CONSTRAINT agent_task_budget_action_limit_check CHECK (action_limit >= 0);

--rollback ALTER TABLE agent_task_budget DROP CONSTRAINT agent_task_budget_action_limit_check;
--rollback ALTER TABLE agent_task_budget ADD CONSTRAINT agent_task_budget_action_limit_check CHECK (action_limit > 0);
