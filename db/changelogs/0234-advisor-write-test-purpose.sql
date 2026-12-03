--liquibase formatted sql

--changeset ai-author:0234-advisor-write-test-purpose
-- agent-coding-iteration REQ-ACI-035: the advisor is consulted at write_test too, because a run that fails
-- there never reaches plan and used to leave an advisor arm with zero consultations. The purpose values are
-- part of the count's shape, so the check constraint widens with the worker, not before it.
ALTER TABLE agent_run_advisor_consultation
    DROP CONSTRAINT agent_run_advisor_consultation_purpose_check;
ALTER TABLE agent_run_advisor_consultation
    ADD CONSTRAINT agent_run_advisor_consultation_purpose_check
    CHECK (purpose IN ('plan', 'failure', 'write_test'));

--rollback DELETE FROM agent_run_advisor_consultation WHERE purpose = 'write_test';
--rollback ALTER TABLE agent_run_advisor_consultation DROP CONSTRAINT agent_run_advisor_consultation_purpose_check;
--rollback ALTER TABLE agent_run_advisor_consultation ADD CONSTRAINT agent_run_advisor_consultation_purpose_check CHECK (purpose IN ('plan', 'failure'));
