--liquibase formatted sql

--changeset ai-author:0162-agent-run-advisor-consultation
-- agent-coding-iteration REQ-ACI-016: one row per consultation of the advisor an attempt (one Agent Run)
-- took. The count lives here, not in the worker's memory, so a restarted Pod cannot start over with a
-- full allowance. A consultation is counted when it starts: the limit bounds calls, not answers.
-- (run_id, ordinal) is unique, so two concurrent takes cannot both receive the last consultation.
CREATE TABLE agent_run_advisor_consultation (
    run_id     UUID NOT NULL REFERENCES agent_run(id) ON DELETE CASCADE,
    ordinal    INTEGER NOT NULL CHECK (ordinal >= 1),
    purpose    TEXT NOT NULL CHECK (purpose IN ('plan', 'failure')),
    taken_at   TIMESTAMPTZ NOT NULL DEFAULT now(),
    PRIMARY KEY (run_id, ordinal)
);

--rollback DROP TABLE agent_run_advisor_consultation;
