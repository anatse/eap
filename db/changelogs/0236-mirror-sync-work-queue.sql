-- Durable scheduled work for each mirror direction.
CREATE TABLE mirror_sync_work (
    mirror_id UUID NOT NULL REFERENCES mirror_config(id) ON DELETE CASCADE,
    direction TEXT NOT NULL CHECK (direction IN ('pull', 'push')),
    due_at TIMESTAMPTZ NOT NULL,
    lease_until TIMESTAMPTZ,
    attempts INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    last_error TEXT,
    PRIMARY KEY (mirror_id, direction)
);

CREATE INDEX mirror_sync_work_due_idx
    ON mirror_sync_work (due_at, lease_until)
    WHERE direction = 'pull';

-- Spread the existing fleet over the first scheduler interval after rollout.
INSERT INTO mirror_sync_work (mirror_id, direction, due_at)
SELECT id, 'pull', NOW() + random() * INTERVAL '5 minutes'
FROM mirror_config
WHERE direction IN ('pull', 'both')
ON CONFLICT (mirror_id, direction) DO NOTHING;
