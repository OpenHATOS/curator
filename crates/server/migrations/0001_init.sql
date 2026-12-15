-- Repositories: remote (pull-through cache), local (private) and virtual.
CREATE TABLE repositories (
    id          bigserial PRIMARY KEY,
    name        text NOT NULL UNIQUE,
    kind        text NOT NULL CHECK (kind IN ('remote', 'local', 'virtual')),
    settings    jsonb NOT NULL DEFAULT '{}',
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now()
);

-- Ordered members of a virtual repo. Lower position wins precedence.
CREATE TABLE virtual_members (
    virtual_id  bigint NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    member_id   bigint NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    position    int NOT NULL,
    PRIMARY KEY (virtual_id, member_id),
    UNIQUE (virtual_id, position) DEFERRABLE INITIALLY DEFERRED
);

-- Crate names within a repo. `normalized_name` is the duplicate-detection key.
CREATE TABLE crates (
    id               bigserial PRIMARY KEY,
    repo_id          bigint NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    name             text NOT NULL,
    name_lower       text NOT NULL,
    normalized_name  text NOT NULL,
    created_at       timestamptz NOT NULL DEFAULT now(),
    UNIQUE (repo_id, normalized_name)
);
CREATE INDEX crates_repo_name_lower_idx ON crates (repo_id, name_lower);

-- One row per published or cached version. Served in `id` order.
CREATE TABLE crate_versions (
    id               bigserial PRIMARY KEY,
    crate_id         bigint NOT NULL REFERENCES crates (id) ON DELETE CASCADE,
    version          text NOT NULL,
    version_key      text NOT NULL, -- semver without build metadata
    index_line       jsonb NOT NULL,
    cksum            text NOT NULL,
    upstream_yanked  boolean NOT NULL DEFAULT false,
    yank_override    boolean NULL,
    blob_sha256      text NULL,
    fetched_at       timestamptz NULL,
    published_at     timestamptz NULL,
    UNIQUE (crate_id, version_key)
);

-- Cache state of a remote repo's upstream index file for one crate name.
CREATE TABLE remote_index_state (
    repo_id          bigint NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    name_lower       text NOT NULL,
    etag             text NULL,
    last_modified    text NULL,
    last_checked_at  timestamptz NOT NULL,
    status           text NOT NULL CHECK (status IN ('ok', 'not_found', 'error')),
    last_ok_status   text NULL CHECK (last_ok_status IN ('ok', 'not_found')),
    last_error       text NULL,
    PRIMARY KEY (repo_id, name_lower)
);

-- Content-addressed .crate files on disk.
CREATE TABLE blobs (
    sha256            text PRIMARY KEY,
    size              bigint NOT NULL,
    created_at        timestamptz NOT NULL DEFAULT now(),
    last_accessed_at  timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE download_counts (
    version_id  bigint NOT NULL REFERENCES crate_versions (id) ON DELETE CASCADE,
    day         date NOT NULL,
    count       bigint NOT NULL DEFAULT 0,
    PRIMARY KEY (version_id, day)
);

-- API tokens. Only the hash of the secret is stored.
CREATE TABLE api_tokens (
    id            bigserial PRIMARY KEY,
    name          text NOT NULL,
    token_hash    text NOT NULL UNIQUE,
    scopes        text[] NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    last_used_at  timestamptz NULL,
    expires_at    timestamptz NULL,
    revoked_at    timestamptz NULL
);

CREATE TABLE admin_user (
    id             bigserial PRIMARY KEY,
    username       text NOT NULL UNIQUE,
    password_hash  text NOT NULL
);

-- Admin web sessions. `id` is the sha256 of the cookie value.
CREATE TABLE sessions (
    id          text PRIMARY KEY,
    admin_id    bigint NOT NULL REFERENCES admin_user (id) ON DELETE CASCADE,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL
);

-- Key/value runtime settings. The key 'global' holds the whole server Settings.
CREATE TABLE settings (
    key    text PRIMARY KEY,
    value  jsonb NOT NULL
);

CREATE TABLE audit_log (
    id       bigserial PRIMARY KEY,
    at       timestamptz NOT NULL DEFAULT now(),
    actor    text NOT NULL,
    action   text NOT NULL,
    target   text NOT NULL,
    details  jsonb NOT NULL DEFAULT '{}'
);
CREATE INDEX audit_log_at_idx ON audit_log (at DESC);
