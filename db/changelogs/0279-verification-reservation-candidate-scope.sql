ALTER TABLE verification_identity_reservation ADD COLUMN candidate_sha TEXT;
UPDATE verification_identity_reservation r SET candidate_sha = i.candidate_sha
FROM verification_workload_intent i WHERE i.workload_hash = r.workload_hash;
ALTER TABLE verification_identity_reservation
    ALTER COLUMN candidate_sha SET NOT NULL,
    DROP CONSTRAINT verification_identity_reservation_pkey,
    ADD PRIMARY KEY (repo_id, candidate_sha, identity, config_hash);
UPDATE verification_identity_reservation r SET state = 'released', updated_at = now()
FROM verification_workload_intent i WHERE i.workload_hash = r.workload_hash
    AND r.state = 'reserved' AND i.state IN ('succeeded', 'failed', 'cancelled', 'timed_out');
