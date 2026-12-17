-- Track GitHub auth decision versions even when no users row exists, and
-- track outage retry eligibility separately from confirmed authorities.

CREATE TABLE github_auth_versions (
    github_id     bigint PRIMARY KEY,
    auth_version  bigint NOT NULL DEFAULT 0
);

INSERT INTO github_auth_versions (github_id, auth_version)
SELECT github_id, auth_version FROM users
ON CONFLICT (github_id) DO NOTHING;

ALTER TABLE users
    ADD COLUMN attempted_authority text NULL,
    ADD COLUMN attempted_at timestamptz NULL;
