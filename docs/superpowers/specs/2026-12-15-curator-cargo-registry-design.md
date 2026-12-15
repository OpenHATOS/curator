# Curator: Cargo pull-through cache, private registry and virtual registry

Date: 2026-12-15
Status: draft for approval (builder-checked)

## Intent

Curator is a self-hosted, Rust-only take on the core of JFrog Artifactory.
The owner uses Artifactory at work and wants the same safety for their own
Rust work:

- **Resilience.** Builds keep working when crates.io is down or when
  upstream removes a crate. (Cargo already downloads yanked versions pinned
  by a lockfile; the cache matters for outages and deletions, and yank
  mirroring only affects new resolution.)
- **Supply-chain control.** One checkpoint that all dependencies pass
  through. Today that means caching, checksum verification, and making sure
  private crate names cannot be hijacked from crates.io. Later it will mean
  blocking and approving open-source crates (out of scope now, but the data
  model must make it a natural addition).
- **Private crates.** A place to `cargo publish` crates that are not on
  crates.io.

Users: the owner and their CI, running on their home server "thor". One
human admin.

## Goals

1. **Remote repository**: lazy pull-through cache of crates.io (any sparse
   registry, configurable upstream). Caches index entries and `.crate` files
   on first request.
2. **Local repository**: a private Cargo registry supporting `cargo publish`,
   `cargo yank` / `--undo`, `cargo search`, and downloads.
3. **Virtual repository**: a single registry endpoint that aggregates an
   ordered list of member repositories (local and/or remote).
4. **Precedence**: the admin sets the member order of each virtual
   repository in the web UI. **The highest member that has a crate name owns
   that name**: all versions of that crate come from that member only.
   Versions are never merged across members.
5. **Web UI** (Nuxt) for admin: repositories, precedence ordering, browsing
   crates/versions, tokens, settings, and a cargo-config snippet generator.
6. **CLI** and **MCP server** (Rust) that talk to the curator API.
7. Postgres for metadata; Docker Compose provides the dev database.

## Non-goals (this version)

- Blocking / approving / quarantining crates (future; design leaves room).
- Vulnerability or license scanning (RustSec etc.).
- Multiple users, roles beyond "admin" + scoped tokens, SSO/LDAP.
- Git index protocol (sparse protocol only; cargo's default since 1.70).
- Package ecosystems other than Cargo.
- Full upfront mirroring of crates.io.
- High availability, multi-node, object storage (S3). Blob storage sits
  behind a trait so S3 can be added later.
- Kubernetes manifests / production deployment to thor (a Dockerfile is in
  scope; how it runs on thor is a later step).

## Anti-goals (failure even if it "works")

- **Fall-through on failure.** If a higher-precedence member cannot answer
  (e.g. the remote's upstream is down and nothing is cached), the virtual
  repo must not silently serve the name from a lower member. It fails closed
  (HTTP 503). Otherwise an outage reopens dependency confusion.
- **Serving an unverified artifact.** Every `.crate` from upstream is
  checked against the index `cksum` (SHA-256) before it is stored or served.
- **Losing cached artifacts because upstream changed.** Upstream yanks or
  deletions never remove cached `.crate` files. Only an admin deletes.
- **Leaking private crates.** Read access requires a token by default.

## Constraints

- Cargo workspace (multi-crate), Rust edition 2024, following the
  conventions of sibling repos (`o2man`, `otakrs`): `crates/` layout,
  workspace lints (`unsafe_code = forbid`, clippy pedantic), `deny.toml`,
  `justfile`, pinned `rust-toolchain.toml`.
- Postgres. Dev DB via `compose.yaml` at the repo root.
- Nuxt for the UI.
- Must work with stock `cargo` **1.74 or later** (no unstable flags) using
  the sparse registry protocol, registry auth (`auth-required`,
  `credential-provider`), and source replacement. CI pins a toolchain ≥ 1.74.

## Approaches considered

| | Approach | Trade-off | Decision |
|---|---|---|---|
| A | Store index **per version as Postgres rows**; render sparse index files from rows on request | More code than blob caching | **Chosen.** Per-version rows make yank overrides, name ownership, and future block/approve rules a column or a join. |
| B | Cache upstream index **files whole** as blobs | Faster to build; per-version policy means parsing blobs at request time, rewrite later | Rejected |
| C | Full mirror of crates.io | Terabytes; contradicts "cache what you use" | Rejected |
| – | Git index protocol support | Large complexity, cargo defaults to sparse | Rejected |

UI packaging (my call): Nuxt is built as a static SPA (`nuxt generate`,
`ssr: false`) and served by the Rust server binary, so production is a
single container with no Node runtime. In development, the Nuxt dev server
proxies `/api` and `/r` to the Rust server.

## Architecture

### Workspace layout (my call, mirrors o2man)

```
Cargo.toml              # workspace
compose.yaml            # postgres for dev
justfile
deny.toml
rust-toolchain.toml
crates/
  core/     curator-core     domain types: crate names, index line (de)serialization,
                             sparse index path rules, precedence resolution logic (pure)
  server/   curator-server   axum binary: cargo protocol, admin JSON API, static UI,
                             sqlx/Postgres, blob store, upstream client
  client/   curator-client   typed async HTTP client for the admin API (shared by cli+mcp)
  cli/      curator-cli      `curator` binary (clap)
  mcp/      curator-mcp      `curator-mcp` binary, stdio MCP server (rmcp)
web/                         Nuxt app
docs/
```

Key libraries (my calls): tokio, axum, sqlx (postgres, compile-time-checked
queries, embedded migrations), reqwest (rustls), serde/serde_json, clap,
rmcp, tracing, argon2, sha2, utoipa (OpenAPI spec for the admin API, used to
generate TypeScript types for the UI). UI: Nuxt 4 + Nuxt UI.

### Repositories

All repositories live in Postgres and are managed from the UI/API. Each has
a unique `name` (URL-safe) and a `kind`:

- `remote`: `upstream_index_url` (default `https://index.crates.io/`),
  `metadata_ttl` (default 10 min), `negative_ttl` (default 5 min),
  `mirror_upstream_yanks` (default true).
- `local`: no extra settings.
- `virtual`: ordered list of member repos (local or remote; virtual-in-virtual
  not allowed), optional `default_publish_target` (a local member) so
  `cargo publish` against the virtual endpoint deploys there.

First-start bootstrap creates `crates-io` (remote), `private` (local) and
`rust` (virtual: `[private, crates-io]`, publish target `private`).

### Cargo-facing URLs

Each repo is a separate Cargo registry under `/r/{repo}/`:

- `GET /r/{repo}/index/config.json` →
  `{"dl": "{base}/r/{repo}/api/v1/crates", "api": "{base}/r/{repo}", "auth-required": true}`
  (`auth-required` follows the global setting.)
- `GET /r/{repo}/index/{prefix path}/{name}` → sparse index file
  (newline-separated JSON lines). Supports `ETag` / `If-None-Match` → 304.
- `GET /r/{repo}/api/v1/crates/{name}/{version}/download` → `.crate` bytes.
- `PUT /r/{repo}/api/v1/crates/new` → publish (local, or virtual with publish
  target).
- `DELETE /r/{repo}/api/v1/crates/{name}/{version}/yank`,
  `PUT .../unyank`. On a local repo: a real yank (`publish` scope). On a
  remote repo: sets a yank override (`admin` scope). On a virtual repo: routed
  to the member that owns the name, then the same rules apply. (My call.)
- `GET /r/{repo}/api/v1/crates?q=&per_page=` → search. For remote, searches
  cached crates only (no upstream search proxying in v1).
- Owners endpoints: return an empty list / not supported (single user).

`base` is the configured `public_url` setting.

Name lookups follow cargo rules: names are case-insensitive and `-`/`_`
equivalent for uniqueness **within one repository**; a normalized name column
enforces this. **Across members of a virtual repo, ownership is decided by the
exact lowercased name** (the name in the sparse index path), because cargo
only accepts index entries whose name matches the one it asked for. (My call.)

Auth responses (my call): `config.json` is always served without a token, so
cargo can learn `auth-required`. With `require_auth_for_read`, index and
download requests without a valid `read` token get 401.

### Data model (Postgres)

- `repositories(id, name, kind, settings jsonb, created_at, updated_at)`
- `virtual_members(virtual_id, member_id, position)` — unique
  `(virtual_id, position)`, reordered transactionally.
- `crates(id, repo_id, name, normalized_name, unique(repo_id, normalized_name))`
- `crate_versions(id, crate_id, version, index_line jsonb, cksum,
  upstream_yanked bool, yank_override bool null, blob_sha256 null,
  fetched_at, published_at, unique(crate_id, version))`
  - effective yanked = `coalesce(yank_override, upstream_yanked)` (for local
    repos `upstream_yanked` is the local yank state).
  - `blob_sha256` is null until the `.crate` has been downloaded (remote).
  - Future: `policy_state` (approved/blocked/quarantined) column added here.
- `remote_index_state(repo_id, normalized_name, etag, last_modified,
  last_checked_at, status ok|not_found|error)` — freshness and negative cache.
- `blobs(sha256, size, created_at, last_accessed_at)` — content-addressed.
- `downloads(version_id, repo_id, at)` or aggregated daily counts (builder's call).
- `api_tokens(id, name, hash, scopes[], created_at, last_used_at, expires_at)`
  scopes: `read`, `publish`, `admin`.
- `admin_user(id, username, password_hash)` single row.
- `audit_log(id, at, actor, action, target, details jsonb)`: publish, yank,
  unyank, override, delete, precedence change, repo create/update/delete,
  token create/revoke.

Blob files live at `{data_dir}/blobs/{aa}/{bb}/{sha256}` behind a
`BlobStore` trait (filesystem impl only). Writes go to a temp file, are
hashed while streaming, verified, then renamed into place.

### Remote repository behaviour

Index request for crate `N`:

1. If `remote_index_state` is fresh (within `metadata_ttl`, or within
   `negative_ttl` for `not_found`): serve from rows.
2. Otherwise revalidate upstream with `If-None-Match`. On 200: upsert rows
   (new versions inserted; `upstream_yanked` updated if
   `mirror_upstream_yanks`; versions that disappeared upstream are **kept**).
   On 304: bump `last_checked_at`. On 404: mark `not_found`. On
   network/5xx error: serve stale rows if any (log + mark `error`), else 503.
3. Concurrent misses for the same name are coalesced (single-flight).

The served index line is the upstream line with `yanked` replaced by the
effective value. Dependency `registry` fields are passed through unchanged.

Download request: if blob present, stream from disk. Otherwise fetch from
the upstream `dl` URL (from upstream `config.json`, cached), verify SHA-256
against `cksum`, store, then serve. Mismatch → 502 and nothing stored.
Upstream down with no blob → 503.

### Local repository behaviour

Publish: parse cargo's publish body (u32 JSON length + metadata JSON + u32
length + `.crate` bytes), validate name/version (semver, no duplicate
version, name not owned by a different normalized spelling), compute
SHA-256, store blob, build the index line (deps converted to index format,
`features`/`features2`, `links`, `rust_version`, `v`), insert rows, audit.
Return cargo's expected JSON (`{"warnings": {...}}`). Validation that the
`.crate` contents match the metadata is not required in v1.

Publish validation against precedence (my call): when a publish arrives
for a local repo, curator checks every virtual repo that has this local repo
as a member. If a higher-ranked member already owns the name in any of them,
the publish is **refused** with a clear error. Otherwise it would succeed but
never become visible, and cargo would wait for the version to appear and then
time out. If a lower-ranked remote also has the name (deliberate shadowing of
crates.io), the publish is allowed and a warning is returned in cargo's
`warnings.other`.

Yank/unyank flip state. An admin "delete version" exists in the UI/API
(destructive, audit-logged); cargo has no delete. **Deleting every version
keeps the `crates` row as a tombstone that still owns the name.** Only an
explicit admin "release name" action removes it. (My call: otherwise deleting
versions would quietly hand the name to crates.io.)

### Virtual repository behaviour (precedence)

For crate `N`, walk members in `position` order:

- local member: owns `N` if it has a `crates` row for `N` (including a
  tombstone with no versions; then it serves an empty index → not found,
  and does not fall through).
- remote member: run the remote index logic above. Owns `N` if it
  resolves to versions (fresh or stale). If upstream says 404 → not owner,
  continue. If upstream errors and the cached state is an expired
  `not_found`, the stale `not_found` is trusted and lookup continues (my
  call: a cached "this name doesn't exist upstream" is known data, and
  without it a crates.io outage would break private crates whenever the
  remote ranks above the local). If it cannot answer at all (error, no
  cached rows, no cached `not_found`) → **stop and return 503** (fail closed).

The first owner's index file is served verbatim (with that member's
effective yank flags). Downloads through the virtual repo resolve the owner
the same way and delegate. No version merging.

**Accepted risk (owner's decision):** ownership is decided by member order
alone; there are no per-name pins or exclude lists in v1. If an admin ranks
a remote above a local repo and someone later registers a private name
upstream, that name moves to the remote. To make this visible, the
reordering UI shows a warning whenever a remote is ranked above a local
member, and the resolution explainer flags names that exist in more than one
member (my calls).

The pure ownership function lives in `curator-core` and is unit-tested with
a table of member states.

Admin UI shows, for any crate name, which member currently owns it in each
virtual repo ("resolution explainer"), useful when debugging precedence.

### Auth

- Global setting `require_auth_for_read` (default true).
- Cargo sends the token in `Authorization` (raw token). Tokens are random,
  shown once, stored as SHA-256 hashes. Scope checks: `read` for index and
  download, `publish` for publish/yank on local, `admin` for everything else.
- Admin API accepts either a bearer token with `admin` scope or the UI
  session cookie (login with the single admin password, argon2; HttpOnly,
  SameSite=Strict session cookie, sessions in Postgres).
- Admin password is set on first start from `CURATOR_ADMIN_PASSWORD`, or a
  random one is generated and printed once to the log.

### Admin JSON API

Under `/api/v1/admin/...`, documented by an OpenAPI spec served at
`/api/openapi.json`. Covers: repositories CRUD, virtual member ordering
(`PUT` full ordered list), crate list/search per repo, crate detail with
versions and effective state, yank override, delete version, resolve
(explain ownership), tokens CRUD, settings, stats (cache size, counts,
upstream health), audit log query. Health: `/healthz`, `/readyz`.

### Web UI pages

- Login
- Dashboard: repo count, cached crates/versions, blob storage size,
  upstream reachability, recent audit events.
- Repositories: list, create/edit per kind.
- Virtual repo detail: **drag-and-drop member ordering** with save, publish
  target selector, resolution explainer for a crate name.
- Crate browser: search across repos; crate page lists versions with
  source repo, checksum, effective yank (upstream vs override), cached-blob
  presence, fetched/published time; actions: yank override, delete version.
- Tokens: create (show once), revoke, last used.
- Settings: public URL, require-auth-for-read.
- Setup: generates `.cargo/config.toml` + `credentials` snippets (below).
- Audit log.

### Client setup (generated by the UI and `curator setup`)

```toml
# .cargo/config.toml
[registries.curator]
index = "sparse+https://curator.example/r/rust/index/"
credential-provider = ["cargo:token"]

[source.crates-io]
replace-with = "curator"
```

**Supported dependency style (owner's decision): plain `foo = "1"`.**
Private crates resolve through the crates-io replacement, as with
Artifactory. A private crate that depends on another private crate also
uses a plain dependency, so cargo writes the crates.io index URL into that
dependency's `registry` field at publish time. Curator stores and serves it
unchanged, and consumers resolve it through the replacement back to curator.
`registry = "curator"` dependencies are not a supported pattern (they make
the same endpoint appear as two sources to cargo).

`cargo login --registry curator <token>`. Because crates-io is replaced,
plain `cargo publish` / `cargo search` refuse to run; always pass
`--registry`. The Setup page and `curator setup` say so. Publishing uses
`cargo publish --registry curator` (virtual publish target) or a dedicated
`[registries.curator-private]` pointing at `/r/private/index/`.

### CLI (`curator`)

Config at `~/.config/curator/config.toml` (url + token), env overrides
`CURATOR_URL`, `CURATOR_TOKEN`. Subcommands:

- `login`, `status`
- `repo list|show|create|update|delete`
- `virtual members <repo>` / `virtual order <repo> <member>...`
- `crate search|show|versions`, `crate yank-override`, `crate delete-version`
- `resolve <virtual> <crate>` (ownership explainer)
- `token list|create|revoke`
- `stats`, `audit`
- `setup <virtual>` (prints cargo config snippets)

Human-readable tables by default, `--json` for scripting.

### MCP server (`curator-mcp`)

Stdio MCP server using `curator-client`. Read-only tools by default:
list repos, search crates, crate detail, resolve ownership, stats, audit
query. Write tools (reorder members, yank override) only when started with
`--allow-writes`. (My call, consistent with o2man-mcp being read-only.)

### Configuration (server)

TOML file + env overrides: `database_url`, `listen_addr`, `public_url`,
`data_dir`, `static_dir` (built UI), log level, upstream HTTP timeouts.
Repo definitions and runtime settings live in Postgres.

### Dev environment

- `compose.yaml`: `postgres:17` with a named volume, port 5432.
- `justfile`: `db-up`, `db-down`, `migrate`, `server`, `web`, `test`,
  `lint`, `build-ui`, `dev` (db + server + web).
- Dockerfile: multi-stage (Node build of UI, Rust build), final distroless
  or slim image containing the server binary and static UI.

## Testing

- `curator-core`: unit tests for index line serde, sparse path computation,
  name normalization, ownership resolution table.
- `curator-server`: integration tests against a real Postgres (compose or
  `sqlx::test`), with a fake upstream sparse registry (wiremock or a small
  axum stub) to cover: cache miss/hit, ETag revalidation, upstream down
  (stale serve, 503 fail-closed), checksum mismatch, upstream yank
  mirroring and override, precedence with name collisions.
- End-to-end: a test (just recipe, CI-able) that starts the server and runs
  real `cargo` against it: generate a lockfile through the virtual repo
  with source replacement, `cargo publish` a private crate, depend on it
  from another crate, `cargo yank`, and fetch from the cache (fresh
  `CARGO_HOME`) after pointing the remote upstream at an unreachable host.
- UI: typecheck + lint; a small Playwright smoke test (login, reorder
  members) is nice-to-have.

## Left to the builder

- Exact crate/module structure inside each crate, error types.
- Download count storage granularity.
- Session implementation details.
- Nuxt component structure and styling within Nuxt UI.
- Whether to also proxy upstream search for remote repos (v1: cached only).
- Garbage collection of unreferenced blobs (admin-triggered command is
  fine; automatic GC not required).
