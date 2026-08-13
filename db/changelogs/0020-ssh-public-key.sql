--liquibase formatted sql

-- Phase 3 (P3-6, P3-T6): SSH public-key auth, the second git transport
-- alongside Smart HTTP (`ARCHITECTURE.md` §3.3's "SSH Key Validator:
-- russh + jsonwebtoken -- matches SSH public keys ... self-issues a JWT").
--
-- Deliberately NOT argon2-hashed like `personal_access_token.token_hash`:
-- a public key is not a secret at rest -- hashing it would buy nothing a
-- direct indexed lookup doesn't already give, since knowing the public
-- key material is not enough to authenticate (the client still has to
-- prove possession of the matching private key via a real signature,
-- which russh verifies before apps/server::ssh_server ever asks this
-- table anything). `fingerprint` is what the lookup is actually keyed on
-- (a real SHA256 fingerprint, computed once by the caller); the full
-- `public_key_openssh` is stored alongside it so a listing UI (or a
-- future "did this exact key change" check) has the real material to
-- show, not just an opaque fingerprint.
--
-- No FK to a USER table, same reasoning as `personal_access_token`:
-- `subject` is the same free-text identity anchor `Claims::subject` uses
-- everywhere else in this project.

--changeset ai-author:0020-ssh-public-key
CREATE TABLE ssh_public_key (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    subject TEXT NOT NULL,
    name TEXT NOT NULL,
    key_type TEXT NOT NULL,
    fingerprint TEXT NOT NULL,
    public_key_openssh TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    revoked_at TIMESTAMPTZ NULL
);

-- The lookup direction ssh_server's own auth_publickey callback needs on
-- every real SSH connection: fingerprint -> subject. Unique because two
-- different registrations of the byte-identical key would otherwise be
-- ambiguous about which `subject` owns it.
CREATE UNIQUE INDEX ssh_public_key_fingerprint_idx ON ssh_public_key (fingerprint);

-- "List my keys" / revoke-by-owner, the same shape personal_access_token's
-- own subject index serves.
CREATE INDEX ssh_public_key_subject_idx ON ssh_public_key (subject);

--rollback DROP TABLE ssh_public_key;
