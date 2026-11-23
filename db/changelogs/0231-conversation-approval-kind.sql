--liquibase formatted sql

-- REQ-AAP-009 names the approver: a person approves the exact intent/spec pair. The table's own
-- header (0128) says "A human approval is immutable evidence", but nothing ever recorded the
-- approver's token kind, so an agent that owns its conversation session could record the
-- approval itself and the adoption fence read it as a person's. The kind is now recorded at
-- approval time and only 'human' counts; existing rows keep NULL and do not count, which
-- re-arms the fence for them and returns the approval action to a person.
--changeset ai-author:0231-conversation-approval-kind
ALTER TABLE conversation_version_approval ADD COLUMN approved_kind TEXT;

--rollback ALTER TABLE conversation_version_approval DROP COLUMN IF EXISTS approved_kind;
