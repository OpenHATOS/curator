-- Hardening GitHub auth: version membership verdicts against delayed checks
-- and bind cached roles to the configured GitHub authority and org.

ALTER TABLE users
    ADD COLUMN auth_version bigint NOT NULL DEFAULT 0,
    ADD COLUMN role_authority text NULL;
