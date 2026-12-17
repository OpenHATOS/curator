-- Curation policies: RustSec advisories, rule settings, waivers, the dependency
-- graph and the decision log. Design: docs/superpowers/specs/2026-12-16-curation-policies-design.md

-- First-seen time for each cached version. Publish dates reuse published_at;
-- published_source records where that date came from ('crates_io' when set).
ALTER TABLE crate_versions ADD COLUMN first_seen_at timestamptz NOT NULL DEFAULT now();
ALTER TABLE crate_versions ADD COLUMN published_source text NULL;

-- Versions cached before this migration were not "just seen". Without this,
-- the immature rule would block every existing version for two days after deploy.
UPDATE crate_versions SET first_seen_at = 'epoch';

-- RustSec advisories, synced from the advisory database. Rows are replaced as
-- a whole by each sync; a failed sync leaves the previous rows in place.
CREATE TABLE advisories (
    id                  text PRIMARY KEY,
    crate_name_lower    text NOT NULL,
    normalized_name     text NOT NULL,
    kind                text NOT NULL CHECK (kind IN ('vulnerability', 'unmaintained', 'unsound', 'notice')),
    aliases             text[] NOT NULL DEFAULT '{}',
    title               text NOT NULL,
    description         text NOT NULL DEFAULT '',
    date                text NOT NULL,
    withdrawn           boolean NOT NULL DEFAULT false,
    cvss                text NULL,
    cvss_score          real NULL,
    patched             text[] NOT NULL DEFAULT '{}',
    unaffected          text[] NOT NULL DEFAULT '{}',
    affected_versions   jsonb NULL,
    url                 text NULL,
    raw                 jsonb NOT NULL DEFAULT '{}'
);
CREATE INDEX advisories_crate_name_lower_idx ON advisories (crate_name_lower);
CREATE INDEX advisories_normalized_name_idx ON advisories (normalized_name);

-- The single row (id = 1) describing the last advisory sync. `commit` holds
-- the ETag of the tarball the rows came from.
CREATE TABLE advisory_sync_state (
    id         int PRIMARY KEY CHECK (id = 1),
    commit     text NULL,
    synced_at  timestamptz NULL,
    status     text NOT NULL CHECK (status IN ('ok', 'error')),
    error      text NULL
);

-- Global settings per rule. Seeded with the defaults from the spec; the
-- params match the typed structs in crates/server/src/curation/mod.rs.
CREATE TABLE policy_rules (
    rule     text PRIMARY KEY CHECK (rule IN ('vulnerable', 'unmaintained', 'stale', 'single_version', 'immature')),
    enabled  boolean NOT NULL DEFAULT true,
    mode     text NOT NULL DEFAULT 'enforce' CHECK (mode IN ('enforce', 'dry_run')),
    params   jsonb NOT NULL DEFAULT '{}'
);
INSERT INTO policy_rules (rule, enabled, mode, params) VALUES
    ('vulnerable',     true, 'enforce', '{"include_unsound": false}'),
    ('unmaintained',   true, 'enforce', '{}'),
    ('stale',          true, 'enforce', '{"max_age_months": 18}'),
    ('single_version', true, 'enforce', '{}'),
    ('immature',       true, 'enforce', '{"min_age_days": 2, "relax_cve": true, "relax_min_cvss": null}');

-- Waivers exempt a crate, a version requirement or one version from a rule
-- (or from all rules when `rule` is NULL). They belong to one remote repo.
CREATE TABLE policy_waivers (
    id                 bigserial PRIMARY KEY,
    repo_id            bigint NOT NULL REFERENCES repositories (id) ON DELETE CASCADE,
    crate_name_lower   text NOT NULL,
    version_req        text NULL,
    rule               text NULL CHECK (rule IS NULL OR rule IN ('vulnerable', 'unmaintained', 'stale', 'single_version', 'immature')),
    reason             text NOT NULL,
    created_by         text NOT NULL,
    created_at         timestamptz NOT NULL DEFAULT now(),
    expires_at         timestamptz NULL,
    revoked_at         timestamptz NULL
);
CREATE INDEX policy_waivers_repo_crate_idx ON policy_waivers (repo_id, crate_name_lower);

-- Dependency edges of each cached version, by crate name and requirement as
-- Cargo's index records them. Rewritten whenever the version's index line is stored.
CREATE TABLE version_deps (
    version_id      bigint NOT NULL REFERENCES crate_versions (id) ON DELETE CASCADE,
    dep_name_lower  text NOT NULL,
    req             text NOT NULL,
    kind            text NOT NULL DEFAULT 'normal',
    optional        boolean NOT NULL DEFAULT false,
    target          text NULL,
    registry        text NULL,
    rename          text NULL
);
CREATE INDEX version_deps_version_idx ON version_deps (version_id);
CREATE INDEX version_deps_dep_name_idx ON version_deps (dep_name_lower);

-- Latest decision per version and rule, for the UI and for detecting changes.
-- The audit log records a row only when a version's blocked state changes.
CREATE TABLE policy_decisions (
    version_id  bigint NOT NULL REFERENCES crate_versions (id) ON DELETE CASCADE,
    rule        text NOT NULL CHECK (rule IN ('vulnerable', 'unmaintained', 'stale', 'single_version', 'immature')),
    outcome     text NOT NULL CHECK (outcome IN ('blocked', 'dry_run', 'waived')),
    mode        text NOT NULL CHECK (mode IN ('enforce', 'dry_run')),
    at          timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (version_id, rule)
);
