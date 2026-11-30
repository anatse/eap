-- Shared mirror concurrency slots. Every server node coordinates through these rows.
CREATE TABLE mirror_sync_slot_lease (
    scope_key TEXT NOT NULL,
    slot_no INTEGER NOT NULL CHECK (slot_no > 0),
    lease_id UUID,
    mirror_id UUID,
    lease_until TIMESTAMPTZ,
    last_used_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (scope_key, slot_no),
    CHECK (
        (lease_id IS NULL AND mirror_id IS NULL AND lease_until IS NULL)
        OR (lease_id IS NOT NULL AND mirror_id IS NOT NULL AND lease_until IS NOT NULL)
    )
);

CREATE INDEX mirror_sync_slot_lease_expiry_idx
    ON mirror_sync_slot_lease (lease_until)
    WHERE lease_id IS NOT NULL;

CREATE INDEX mirror_sync_slot_lease_idle_idx
    ON mirror_sync_slot_lease (last_used_at)
    WHERE lease_id IS NULL;
