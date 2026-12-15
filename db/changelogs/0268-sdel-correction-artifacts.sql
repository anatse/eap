--liquibase formatted sql

-- SDEL task 2.2 (REQ-SDEL-002/003): a derived projection of the structured correction an
-- `implementation_correction` declares in its own versioned `openspec/changes/<slug>/change.yaml`.
-- OpenSpec stays the single normative source; this column is a readable copy, never an input to
-- validation, and a change that declares no correction simply carries NULL.
--changeset ai-author:0268-sdel-correction-artifacts
ALTER TABLE spec_change ADD COLUMN correction JSONB;
