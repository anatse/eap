--liquibase formatted sql

-- Учётные данные зеркала имеют стабильный идентификатор, а SecretStore ID
-- можно менять при ротации. Отозванная строка остаётся для диагностики
-- зеркал, которые на неё ссылаются.
--changeset ai-author:0232-mirror-credentials
CREATE TABLE mirror_credential (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    org_id UUID NULL REFERENCES organization(id) ON DELETE SET NULL,
    label TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('https_token', 'https_username_password', 'ssh_key', 'legacy')),
    secret_id UUID NULL REFERENCES secret(id) ON DELETE SET NULL,
    revoked_at TIMESTAMPTZ NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX mirror_credential_org_id_idx ON mirror_credential (org_id, revoked_at, label);

ALTER TABLE mirror_config DROP CONSTRAINT IF EXISTS mirror_config_direction_check;
ALTER TABLE mirror_config ADD CONSTRAINT mirror_config_direction_check CHECK (direction IN ('push', 'pull', 'both'));

-- Переносим прежние ссылки на SecretStore в стабильную таблицу, сохраняя ID.
INSERT INTO mirror_credential (id, org_id, label, kind, secret_id, revoked_at)
SELECT DISTINCT ON (m.credentials_secret_id)
       m.credentials_secret_id,
       r.org_id,
       'Imported mirror credential',
       'legacy',
       s.id,
       CASE WHEN s.id IS NULL THEN now() ELSE NULL END
FROM mirror_config m
JOIN repository r ON r.id = m.repo_id
LEFT JOIN secret s ON s.id = m.credentials_secret_id
WHERE m.credentials_secret_id IS NOT NULL
ORDER BY m.credentials_secret_id, m.id
ON CONFLICT (id) DO NOTHING;

--rollback DROP TABLE mirror_credential;
