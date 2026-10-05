--liquibase formatted sql

-- Product-process cancellation remains a durable request until the controller
-- has stopped only the Jobs that belong to the execution.
--changeset ai-author:0181-product-process-cancel
ALTER TABLE product_process_execution DROP CONSTRAINT product_process_execution_status_check;
ALTER TABLE product_process_execution ADD CONSTRAINT product_process_execution_status_check
    CHECK (status IN ('active', 'pausing', 'paused', 'cancelling', 'cancelled', 'discovery_rejected'));

ALTER TABLE product_process_execution_command DROP CONSTRAINT product_process_execution_command_action_check;
ALTER TABLE product_process_execution_command ADD CONSTRAINT product_process_execution_command_action_check
    CHECK (action IN ('pause', 'resume', 'cancel'));
ALTER TABLE product_process_execution_command DROP CONSTRAINT product_process_execution_command_result_status_check;
ALTER TABLE product_process_execution_command ADD CONSTRAINT product_process_execution_command_result_status_check
    CHECK (result_status IN ('active', 'pausing', 'paused', 'cancelling', 'cancelled', 'discovery_rejected'));

ALTER TABLE product_process_execution_event DROP CONSTRAINT product_process_execution_event_event_type_check;
ALTER TABLE product_process_execution_event ADD CONSTRAINT product_process_execution_event_event_type_check
    CHECK (event_type IN ('pause_requested', 'pause_confirmed', 'resumed', 'cancel_requested', 'cancel_confirmed'));
ALTER TABLE product_process_execution_event DROP CONSTRAINT product_process_execution_event_from_status_check;
ALTER TABLE product_process_execution_event ADD CONSTRAINT product_process_execution_event_from_status_check
    CHECK (from_status IN ('active', 'pausing', 'paused', 'cancelling', 'cancelled', 'discovery_rejected'));
ALTER TABLE product_process_execution_event DROP CONSTRAINT product_process_execution_event_to_status_check;
ALTER TABLE product_process_execution_event ADD CONSTRAINT product_process_execution_event_to_status_check
    CHECK (to_status IN ('active', 'pausing', 'paused', 'cancelling', 'cancelled', 'discovery_rejected'));

--rollback ALTER TABLE product_process_execution_event DROP CONSTRAINT product_process_execution_event_to_status_check;
--rollback ALTER TABLE product_process_execution_event ADD CONSTRAINT product_process_execution_event_to_status_check CHECK (to_status IN ('active', 'pausing', 'paused'));
--rollback ALTER TABLE product_process_execution_event DROP CONSTRAINT product_process_execution_event_from_status_check;
--rollback ALTER TABLE product_process_execution_event ADD CONSTRAINT product_process_execution_event_from_status_check CHECK (from_status IN ('active', 'pausing', 'paused'));
--rollback ALTER TABLE product_process_execution_event DROP CONSTRAINT product_process_execution_event_event_type_check;
--rollback ALTER TABLE product_process_execution_event ADD CONSTRAINT product_process_execution_event_event_type_check CHECK (event_type IN ('pause_requested', 'pause_confirmed', 'resumed'));
--rollback ALTER TABLE product_process_execution_command DROP CONSTRAINT product_process_execution_command_result_status_check;
--rollback ALTER TABLE product_process_execution_command ADD CONSTRAINT product_process_execution_command_result_status_check CHECK (result_status IN ('active', 'pausing', 'paused'));
--rollback ALTER TABLE product_process_execution_command DROP CONSTRAINT product_process_execution_command_action_check;
--rollback ALTER TABLE product_process_execution_command ADD CONSTRAINT product_process_execution_command_action_check CHECK (action IN ('pause', 'resume'));
--rollback ALTER TABLE product_process_execution DROP CONSTRAINT product_process_execution_status_check;
--rollback ALTER TABLE product_process_execution ADD CONSTRAINT product_process_execution_status_check CHECK (status IN ('active', 'pausing', 'paused'));
