-- GitHub sign-in: users, sessions for users, login attempts, token ownership.

-- Existing sessions are not migrated. Everyone signs in again once.
DELETE FROM sessions;

-- One row per GitHub account that has signed in. `role` is 'none' once the
-- account has lost access; the row stays so that a later sign-in reuses it.
CREATE TABLE users (
    id                        bigserial PRIMARY KEY,
    github_id                 bigint NOT NULL UNIQUE,
    login                     text NOT NULL,
    role                      text NOT NULL CHECK (role IN ('owner', 'member', 'none')),
    role_checked_at           timestamptz NOT NULL,
    last_ok_check_at          timestamptz NOT NULL,
    access_token_enc          text NOT NULL,
    access_token_expires_at   timestamptz NOT NULL,
    refresh_token_enc         text NOT NULL,
    refresh_token_expires_at  timestamptz NOT NULL,
    created_at                timestamptz NOT NULL DEFAULT now(),
    last_login_at             timestamptz NOT NULL
);

-- A session belongs to the password admin or to a GitHub user, never both.
ALTER TABLE sessions ALTER COLUMN admin_id DROP NOT NULL;
ALTER TABLE sessions ADD COLUMN user_id bigint NULL REFERENCES users (id) ON DELETE CASCADE;
ALTER TABLE sessions ADD CONSTRAINT sessions_one_principal
    CHECK (num_nonnulls(admin_id, user_id) = 1);

-- Pending GitHub sign-ins. Expired rows are pruned when a new attempt starts.
CREATE TABLE login_attempts (
    id             text PRIMARY KEY,
    state          text NOT NULL,
    code_verifier  text NOT NULL,
    next           text NULL,
    expires_at     timestamptz NOT NULL
);

-- Tokens created by a GitHub user record that user. NULL for tokens made by
-- the password admin or before this migration.
ALTER TABLE api_tokens ADD COLUMN created_by_user_id bigint NULL REFERENCES users (id);
