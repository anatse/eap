-- EE-1 verification-result-collection correction (task 1.5 of ee1-reuse-correction):
-- the full collected validation log is durably stored in BlobStore; the
-- execution record keeps the binding (key, sha256, size). Diagnostics stay
-- bounded in the row; evidence ingestion already consumed the full log.
-- Historical rows simply have NULL bindings and are never rewritten.
ALTER TABLE validation_execution
    ADD COLUMN IF NOT EXISTS log_blob_key TEXT,
    ADD COLUMN IF NOT EXISTS log_blob_sha256 TEXT,
    ADD COLUMN IF NOT EXISTS log_blob_size BIGINT;
--rollback ALTER TABLE validation_execution DROP COLUMN IF EXISTS log_blob_size;
--rollback ALTER TABLE validation_execution DROP COLUMN IF EXISTS log_blob_sha256;
--rollback ALTER TABLE validation_execution DROP COLUMN IF EXISTS log_blob_key;
