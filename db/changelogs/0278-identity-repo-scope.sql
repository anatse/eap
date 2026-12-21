-- EE-1 reservation-scope correction (follow-up to task 1.3, ee1-reuse-correction):
-- identity reservations are scoped to their repository. The previous global
-- key (identity, config_hash) let two repositories holding the same declared
-- test under the same command block each other's plans — one repository's
-- live lease withheld another repository's unrelated acceptance.
ALTER TABLE verification_identity_reservation ADD COLUMN repo_id UUID;
UPDATE verification_identity_reservation r
    SET repo_id = i.repo_id
    FROM verification_workload_intent i
    WHERE i.workload_hash = r.workload_hash;
DELETE FROM verification_identity_reservation WHERE repo_id IS NULL;
ALTER TABLE verification_identity_reservation ALTER COLUMN repo_id SET NOT NULL;
ALTER TABLE verification_identity_reservation DROP CONSTRAINT verification_identity_reservation_pkey;
ALTER TABLE verification_identity_reservation ADD PRIMARY KEY (repo_id, identity, config_hash);
--rollback ALTER TABLE verification_identity_reservation DROP CONSTRAINT verification_identity_reservation_pkey;
--rollback ALTER TABLE verification_identity_reservation ADD CONSTRAINT verification_identity_reservation_pkey PRIMARY KEY (identity, config_hash);
--rollback ALTER TABLE verification_identity_reservation DROP COLUMN repo_id;
