# Curator Plan 1: Core + Server Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A working `curator-server` binary that serves remote (crates.io pull-through), local (private publish) and virtual (ordered precedence) Cargo sparse registries, plus the admin JSON API, backed by Postgres and a content-addressed blob store.

**Architecture:** `curator-core` holds pure, unit-tested domain logic (names, sparse paths, index lines, publish body parsing, precedence decisions, admin API DTOs). `curator-server` is an axum app: cargo protocol routes under `/r/{repo}/`, admin API under `/api/v1/`, Postgres via sqlx (runtime queries + embedded migrations), blobs on disk. Remote, local and virtual repos implement one `IndexAnswer`-returning lookup so the virtual repo composes them.

**Tech Stack:** Rust 1.100 / edition 2024, tokio, axum, sqlx (postgres, runtime-tokio, tls-rustls, migrate), reqwest (rustls, stream), serde/serde_json, semver, sha2, hex, argon2, rand, figment (TOML + env), tracing/tracing-subscriber, utoipa (+ utoipa-axum), dashmap, tempfile/wiremock (dev). Add each with `cargo add` to get the current version.

**Spec:** `docs/superpowers/specs/2026-12-15-curator-cargo-registry-design.md`. Read it before any task.

**Plan series:** this is Plan 1 of 3. Plan 2 (`2026-12-15-curator-2-client-cli-mcp.md`) and Plan 3 (`2026-12-15-curator-3-web-ui.md`) build on the admin API produced here.

## Global Constraints

- Toolchain pinned in `rust-toolchain.toml`: `channel = "1.100.0"`, components `rustfmt`, `clippy`. Edition 2024, `resolver = "3"`.
- Supported clients: stock `cargo` ≥ 1.74, sparse protocol only, no unstable flags.
- Workspace lints (copy from `../o2man/Cargo.toml`): `unsafe_code = "forbid"`, `missing_debug_implementations = "warn"`, clippy `all` + `pedantic` warn, `module_name_repetitions = "allow"`. `cargo clippy --all-targets -- -D warnings` must pass at every commit.
- License `MIT`, `publish = false` for all workspace crates.
- Crate names: `curator-core`, `curator-server` (binary `curator-server`), later `curator-client`, `curator-cli` (binary `curator`), `curator-mcp` (binary `curator-mcp`).
- Postgres 17. Dev DB via `compose.yaml`, run with `podman compose` (this machine has podman + podman-compose; the justfile reads `COMPOSE` env, default `podman compose`).
- Dev `DATABASE_URL=postgres://curator:curator@localhost:5432/curator`.
- Defaults from spec: remote `upstream_index_url = "https://index.crates.io/"`, `metadata_ttl = 600s`, `negative_ttl = 300s`, `mirror_upstream_yanks = true`; `require_auth_for_read = true`.
- Bootstrap repos: `crates-io` (remote), `private` (local), `rust` (virtual, members `[private, crates-io]`, `default_publish_target = private`).
- Token scopes: `read`, `publish`, `admin`. `admin` implies the others; `publish` implies `read`.
- Cargo error responses: JSON `{"errors":[{"detail":"<message>"}]}` with an appropriate 4xx/5xx status.
- Deviation from spec library list (implementer's simplification, already decided): sqlx **runtime** queries (`query_as::<_, T>` + `FromRow`), not compile-time macros, so builds never need a live DB or `.sqlx` cache.
- Never delete a blob or version row except through an explicit admin action.

## Review Focus

1. **Mixed-case and `-`/`_` names.** A crate published as `Foo_Bar` must be served at `/r/private/index/fo/o_/foo_bar` (cargo lowercases the path), and a second publish of `foo-bar` to the same repo must be rejected as a duplicate name. Tests: Task 2 (paths), Task 9 (`publish_rejects_normalized_duplicate`, `index_served_for_mixed_case_name`).
2. **Unknown or newer fields in upstream index lines** (`v: 2`, `features2`, `rust_version`, future keys). These must pass through byte-for-byte except `yanked`, and one malformed line must be skipped with a warning without failing the whole file. Tests: Task 3 (`roundtrip_preserves_unknown_fields`), Task 10 (`malformed_upstream_line_is_skipped`).
3. **Parallel first requests for the same uncached crate**, which is what cargo does during resolution. There must be exactly one upstream fetch and no unique-constraint errors. Test: Task 10 (`concurrent_misses_fetch_upstream_once`).
4. **Large `.crate` files.** The publish body limit defaults to 10 MiB (`max_publish_bytes`, configurable). A larger body returns 413 in cargo error format, and downloads stream without buffering the whole file. Test: Task 9 (`publish_over_limit_returns_413`).
5. **Prerelease and build-metadata versions.** `1.0.0-alpha.1` must download correctly. `1.0.0+a` followed by `1.0.0+b` is a duplicate, because build metadata is ignored, as on crates.io. Test: Task 9 (`publish_rejects_build_metadata_duplicate`, `download_prerelease`).

---

## File Structure

```
Cargo.toml  rust-toolchain.toml  deny.toml  justfile  compose.yaml  .env.example  curator.example.toml  Dockerfile  .dockerignore
crates/core/src/
  lib.rs
  name.rs          CrateName, normalization, sparse index path
  index.rs         IndexLine / IndexDep serde, render file
  publish.rs       publish body parsing, metadata -> IndexLine
  precedence.rs    MemberState, decide(), resolve_owner()
  api.rs           admin API DTOs (serde; utoipa ToSchema behind feature "openapi")
  scope.rs         Scope enum + implication rules
crates/server/
  migrations/0001_init.sql
  src/main.rs      CLI args, tracing, run
  src/lib.rs       pub mod ...; pub async fn run(config)
  src/config.rs    Config (figment)
  src/state.rs     AppState
  src/error.rs     AppError, CargoError -> IntoResponse
  src/db.rs        connect + migrate
  src/bootstrap.rs default repos, admin password, settings
  src/settings.rs  runtime settings (public_url, require_auth_for_read)
  src/audit.rs     audit::record()
  src/blob.rs      BlobStore trait, FsBlobStore
  src/auth/{mod.rs,tokens.rs,session.rs,extract.rs}
  src/repos/{mod.rs,model.rs,local.rs,remote.rs,upstream.rs,virtual_.rs,singleflight.rs}
  src/cargo_api/{mod.rs,config_json.rs,index.rs,download.rs,publish.rs,yank.rs,search.rs}
  src/admin/{mod.rs,repos.rs,crates.rs,resolve.rs,tokens.rs,settings.rs,stats.rs,audit.rs,openapi.rs}
  src/static_ui.rs
  tests/common/mod.rs   TestApp harness
  tests/{health.rs,auth.rs,local_repo.rs,remote_repo.rs,virtual_repo.rs,admin_api.rs}
scripts/e2e.sh          real-cargo end-to-end
```

---

### Task 1: Workspace scaffold, dev DB, health endpoints

**Files:**
- Create: `Cargo.toml`, `rust-toolchain.toml`, `deny.toml` (copy `../o2man/deny.toml` if present, else `cargo deny init` and allow MIT/Apache-2.0/BSD/ISC/Unicode/Zlib/MPL-2.0), `justfile`, `compose.yaml`, `.env.example`, `curator.example.toml`
- Create: `crates/core/{Cargo.toml,src/lib.rs}`, `crates/server/{Cargo.toml,src/main.rs,src/lib.rs,src/config.rs,src/state.rs,src/db.rs,src/error.rs}`, `crates/server/migrations/0001_init.sql` (empty placeholder `SELECT 1;` replaced in Task 5)
- Modify: `.gitignore` (add `.env`, `/data`, `web/node_modules`, `web/.output`, `web/.nuxt`, `web/dist`)
- Test: `crates/server/tests/common/mod.rs`, `crates/server/tests/health.rs`

**Interfaces:**
- Produces:
  - `curator_server::config::Config { database_url: String, listen_addr: SocketAddr, public_url: Option<Url>, data_dir: PathBuf, static_dir: Option<PathBuf>, max_publish_bytes: usize /*10*1024*1024*/, upstream_timeout_secs: u64 /*30*/, admin_password: Option<String> }`, loaded by `Config::load(path: Option<&Path>) -> anyhow::Result<Config>`. File `curator.toml` + env prefix `CURATOR_` (`CURATOR_DATABASE_URL` and plain `DATABASE_URL` both accepted; `CURATOR_ADMIN_PASSWORD`).
  - `curator_server::state::AppState` (Clone; fields `pool: PgPool`, `config: Arc<Config>`, `blobs: Arc<dyn BlobStore>` added in Task 7, `http: reqwest::Client`, others added by later tasks).
  - `curator_server::build_router(state: AppState) -> axum::Router`
  - `curator_server::db::connect_and_migrate(url: &str) -> anyhow::Result<PgPool>` using `sqlx::migrate!("./migrations")`.
  - Test harness `tests/common/mod.rs`: `pub struct TestApp { pub base: String, pub pool: PgPool, pub admin_token: String /* set from Task 6 */, pub data_dir: TempDir }` and `pub async fn spawn(pool: PgPool) -> TestApp`, which binds `127.0.0.1:0`, builds the state with a temp `data_dir`, and runs the router in a background task. Tests use `#[sqlx::test]` (requires `DATABASE_URL` pointing at the compose DB; sqlx creates a throwaway database per test).

- [ ] **Step 1: Write workspace files.** Root `Cargo.toml` with members `crates/core`, `crates/server`, `[workspace.package]` (version `0.1.0`, edition `2024`, rust-version `1.100`, license `MIT`, publish `false`), lints as in Global Constraints, `[profile.release] lto = "thin"`, `strip = "debuginfo"`. `compose.yaml`: service `db`, image `docker.io/library/postgres:17`, env user/password/db `curator`, port `5432:5432`, named volume `curator-pg`, healthcheck `pg_isready -U curator`. `justfile` recipes: `db-up` (`{{compose}} up -d db`), `db-down`, `server` (`cargo run -p curator-server -- --config curator.example.toml`), `test` (`cargo test --workspace`), `lint` (`cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings`), `e2e` (Task 14).

- [ ] **Step 2: Write the failing test** `crates/server/tests/health.rs`:

```rust
#[sqlx::test]
async fn healthz_and_readyz_ok(pool: PgPool) {
    let app = common::spawn(pool).await;
    let c = reqwest::Client::new();
    assert_eq!(c.get(format!("{}/healthz", app.base)).send().await.unwrap().status(), 200);
    let r = c.get(format!("{}/readyz", app.base)).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.text().await.unwrap(), "ok");
}
```

- [ ] **Step 3: Run `just db-up && cargo test -p curator-server --test health`.** Expected: compile failure, because `build_router` and `spawn` don't exist yet.

- [ ] **Step 4: Implement** `Config::load`, `connect_and_migrate`, `AppState`, `build_router` with `GET /healthz` → `"ok"` and `GET /readyz` → runs `SELECT 1` and returns `"ok"` or 503, plus `main.rs` (`--config <path>` via clap, tracing-subscriber with `RUST_LOG`, default `info`). `AppError` in `error.rs`: an enum with `NotFound(String)`, `BadRequest(String)`, `Unauthorized`, `Forbidden`, `Conflict(String)`, `PayloadTooLarge`, `BadGateway(String)`, `Unavailable(String)`, `Internal(anyhow::Error)`. Its `IntoResponse` emits the cargo error JSON and status.

- [ ] **Step 5: Run the test again.** Expected: PASS. Then run `just lint`. Expected: clean.

- [ ] **Step 6: Commit** with message `feat: scaffold workspace, dev db and health endpoints`.

---

### Task 2: Crate names and sparse index paths (core)

**Files:** Create `crates/core/src/name.rs`; Test: inline `#[cfg(test)]` in the same file.

**Interfaces:**
- Produces:
  - `pub struct CrateName(String)`. `CrateName::parse(s: &str) -> Result<CrateName, NameError>`. The rules are: 1–64 chars; ASCII alphanumeric plus `-` and `_`; first char must be alphabetic.
  - `as_str(&self) -> &str` returns the original spelling.
  - `lower(&self) -> String`.
  - `normalized(&self) -> String`: lowercase, then `-` → `_`.
  - `pub fn index_path(name_lower: &str) -> String`
  - `pub fn parse_index_path(path: &str) -> Option<String>`: validates the prefix segments against the name and returns the name.

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn paths() {
    assert_eq!(index_path("a"), "1/a");
    assert_eq!(index_path("ab"), "2/ab");
    assert_eq!(index_path("abc"), "3/a/abc");
    assert_eq!(index_path("serde"), "se/rd/serde");
    assert_eq!(index_path("foo_bar"), "fo/o_/foo_bar");
}
#[test] fn parse_paths() {
    assert_eq!(parse_index_path("se/rd/serde").as_deref(), Some("serde"));
    assert_eq!(parse_index_path("3/a/abc").as_deref(), Some("abc"));
    assert_eq!(parse_index_path("xx/rd/serde"), None);
    assert_eq!(parse_index_path("se/rd/Serde"), None); // must be lowercase
}
#[test] fn normalization() {
    let n = CrateName::parse("Foo-Bar").unwrap();
    assert_eq!(n.lower(), "foo-bar");
    assert_eq!(n.normalized(), "foo_bar");
    assert!(CrateName::parse("1abc").is_err());
    assert!(CrateName::parse("a b").is_err());
    assert!(CrateName::parse(&"a".repeat(65)).is_err());
}
```

- [ ] **Step 2:** Run `cargo test -p curator-core name`. Expected: FAIL to compile.
- [ ] **Step 3:** Implement `name.rs` and export it from `lib.rs`.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(core): crate names and sparse index paths`.

---

### Task 3: Index lines (core)

**Files:** Create `crates/core/src/index.rs`; tests inline.

**Interfaces:**
- Produces:
  - `pub struct IndexLine { pub name: String, pub vers: String, pub deps: Vec<IndexDep>, pub cksum: String, pub features: BTreeMap<String, Vec<String>>, pub yanked: bool, pub links: Option<String>, pub v: Option<u32>, pub features2: Option<BTreeMap<String, Vec<String>>>, pub rust_version: Option<String>, #[serde(flatten)] pub extra: serde_json::Map<String, Value> }`. Skip `None` fields when serializing.
  - `pub struct IndexDep { name, req, features: Vec<String>, optional: bool, default_features: bool, target: Option<String>, kind: Option<String>, registry: Option<String>, package: Option<String>, #[serde(flatten)] extra }`
  - `pub fn parse_index_file(body: &str) -> (Vec<(IndexLine, serde_json::Value)>, usize /*skipped*/)`: keeps the raw `Value` for each line and skips lines that fail to parse.
  - `pub fn set_yanked(raw: &mut serde_json::Value, yanked: bool)`
  - `pub fn render_index_file(lines: impl IntoIterator<Item = serde_json::Value>) -> String`: one compact JSON object per line, each ending in `\n`.
  - Server tasks store the **raw** `Value` (in jsonb), so unknown fields survive untouched.

- [ ] **Step 1: Failing tests.**
  - `roundtrip_preserves_unknown_fields`: parse a line with `"v":2,"features2":{"x":["dep:y"]},"future_key":{"a":1}`, then set `yanked` true. The rendered output must contain `"future_key":{"a":1}` and `"yanked":true`.
  - `malformed_line_skipped`: a file with 2 valid lines and `{not json` returns 2 lines and `skipped == 1`.
  - `empty_file`: parsing `""` returns `(vec![], 0)`.
- [ ] **Step 2:** Run `cargo test -p curator-core index`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(core): sparse index line model`.

---

### Task 4: Precedence decisions, scopes and admin API DTOs (core)

**Files:** Create `crates/core/src/precedence.rs`, `crates/core/src/scope.rs`, `crates/core/src/api.rs`; tests inline in the first two.

**Interfaces:**
- Produces:
  - `pub enum MemberState { Owns, Absent, Unavailable }`
  - `pub enum Decision { Own, Skip, FailClosed }`, `pub fn decide(s: MemberState) -> Decision`
  - `pub enum Resolution { Owner(usize), NotFound, Unavailable(usize) }`, `pub fn resolve_owner(states: &[MemberState]) -> Resolution`: takes the first `Owns` and stops at the first `Unavailable`.
  - `pub enum Scope { Read, Publish, Admin }`, serialized as lowercase. `Scope::satisfies(have: &[Scope], need: Scope) -> bool`: `Admin` ⇒ all, `Publish` ⇒ `Read`.
  - `api.rs`: DTOs with `Serialize + Deserialize + Debug + Clone` and `#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]`:
    - `RepoKind {Remote, Local, Virtual}` (lowercase)
    - `RemoteSettings {upstream_index_url, metadata_ttl_secs, negative_ttl_secs, mirror_upstream_yanks}`
    - `VirtualSettings {default_publish_target: Option<String>}`
    - `Repo {name, kind, remote: Option<RemoteSettings>, virtual_: Option<VirtualSettings> /* serde rename "virtual" */, members: Vec<String>, created_at}`
    - `CreateRepo {name, kind, remote, virtual_}`, `UpdateRepo {remote, virtual_}`
    - `SetMembers {members: Vec<String>}`
    - `CrateSummary {repo, name, latest: Option<String>, versions: u32}`
    - `CrateVersion {version, cksum, yanked, upstream_yanked, yank_override: Option<bool>, cached: bool, fetched_at, published_at}`
    - `CrateDetail {repo, name, versions: Vec<CrateVersion>, tombstone: bool}`
    - `YankOverride {yanked: Option<bool>}`
    - `MemberResolution {member, kind, state: String /* "owns"|"absent"|"unavailable"|"not_checked" */}`
    - `ResolveResult {virtual_repo, crate_name, owner: Option<String>, fail_closed: bool, members: Vec<MemberResolution>, multiple_members_have_name: bool}`
    - `TokenInfo {id, name, scopes, created_at, last_used_at, expires_at}`
    - `CreateToken {name, scopes, expires_at: Option<…>}`, `CreatedToken {info: TokenInfo, token: String}`
    - `Settings {public_url: Option<String>, require_auth_for_read: bool}`
    - `Stats {repos, crates, versions, cached_blobs, blob_bytes, upstreams: Vec<UpstreamHealth {repo, ok: bool, last_error: Option<String>, last_checked_at}>}`
    - `AuditEntry {id, at, actor, action, target, details}`
    - `Page<T> {items, total}`
    - `Login {username, password}`, `Me {username}`
  - Timestamps are `chrono::DateTime<Utc>` (add `chrono` with the serde feature).

- [ ] **Step 1: Failing tests.**
  - `resolve_owner` table:
    - `[Absent, Owns]` → `Owner(1)`
    - `[Owns, Unavailable]` → `Owner(0)`
    - `[Unavailable, Owns]` → `Unavailable(0)`
    - `[Absent, Absent]` → `NotFound`
    - `[]` → `NotFound`
  - `satisfies`:
    - `([Admin], Publish)` → true
    - `([Publish], Read)` → true
    - `([Read], Publish)` → false
  - DTO test: serialize a `Repo` with `virtual_` set. The output contains key `"virtual"`.
- [ ] **Step 2:** Run `cargo test -p curator-core`. Expected: FAIL.
- [ ] **Step 3:** Implement. Add the `openapi` feature to core with an optional `utoipa` dependency.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(core): precedence, scopes, admin DTOs`.

---

### Task 5: Schema, settings, audit, bootstrap

**Files:**
- Replace `crates/server/migrations/0001_init.sql`.
- Create `src/bootstrap.rs`, `src/settings.rs`, `src/audit.rs`, `src/repos/model.rs`.
- Test: `tests/bootstrap.rs`.

**Schema** (exact tables; use `bigserial` ids and `timestamptz default now()`):
- `repositories(id, name text unique not null, kind text check in ('remote','local','virtual'), settings jsonb not null default '{}', created_at, updated_at)`
- `virtual_members(virtual_id fk on delete cascade, member_id fk, position int, primary key(virtual_id, member_id), unique(virtual_id, position) deferrable initially deferred)`
- `crates(id, repo_id fk on delete cascade, name text, name_lower text, normalized_name text, created_at, unique(repo_id, normalized_name))`
  - index on `(repo_id, name_lower)`
- `crate_versions(id, crate_id fk on delete cascade, version text, version_key text /* semver without build metadata */, index_line jsonb, cksum text, upstream_yanked bool default false, yank_override bool null, blob_sha256 text null, fetched_at timestamptz null, published_at timestamptz null, unique(crate_id, version_key))`
  - served order: `id` ascending
- `remote_index_state(repo_id fk on delete cascade, name_lower text, etag text null, last_modified text null, last_checked_at timestamptz, status text check in ('ok','not_found','error'), last_ok_status text null /* 'ok'|'not_found': last non-error answer */, last_error text null, primary key(repo_id, name_lower))`
- `blobs(sha256 text primary key, size bigint, created_at, last_accessed_at)`
- `download_counts(version_id fk on delete cascade, day date, count bigint, primary key(version_id, day))`
- `api_tokens(id, name, token_hash text unique, scopes text[], created_at, last_used_at null, expires_at null, revoked_at null)`
- `admin_user(id, username text unique, password_hash text)`
- `sessions(id text primary key /* sha256 of cookie value */, admin_id fk, created_at, expires_at)`
- `settings(key text primary key, value jsonb)`
- `audit_log(id, at, actor text, action text, target text, details jsonb)`, with an index on `at desc`

**Interfaces:**
- Produces:
  - `repos::model::RepoRow { id: i64, name: String, kind: RepoKind, settings: serde_json::Value }`
  - Accessors: `remote_settings(&self) -> RemoteSettings` (fills defaults) and `virtual_settings(&self) -> VirtualSettings`
  - `repos::model::get_repo(pool, name) -> Result<Option<RepoRow>>`
  - `repos::model::members(pool, virtual_id) -> Result<Vec<RepoRow>>`, ordered by position
  - `settings::get(pool) -> Result<curator_core::api::Settings>` (defaults: `public_url: None`, `require_auth_for_read: true`) and `settings::put(pool, &Settings)`
  - `settings::public_base(&Settings, &Config, request_host: Option<&str>) -> String`: priority is the settings `public_url`, then config `public_url`, then `http://{Host header}`. No trailing slash.
  - `audit::record(pool: impl PgExecutor, actor: &str, action: &str, target: &str, details: serde_json::Value) -> Result<()>`. Action names are `repo.create`, `repo.update`, `repo.delete`, `virtual.members`, `crate.publish`, `crate.yank`, `crate.unyank`, `crate.yank_override`, `crate.delete_version`, `crate.release_name`, `token.create`, `token.revoke`, `settings.update`, and `admin.login`.
  - `bootstrap::run(pool, config) -> Result<()>`:
    - Idempotent.
    - Creates the 3 default repos only when the `repositories` table is empty.
    - Creates the admin user `admin` if none exists. The password comes from `config.admin_password`, or else is 24 random alphanumeric chars logged once at `warn` as `generated admin password: …`. Hashed with argon2id.
  - `run()` calls `bootstrap::run` after migrating.

- [ ] **Step 1: Failing tests** in `tests/bootstrap.rs`:
  - `bootstrap_creates_defaults_once`: run twice. Expect 3 repos; `members("rust") == ["private","crates-io"]`; `default_publish_target == Some("private")`; one admin user.
  - `bootstrap_respects_existing_repos`: insert one repo first. Bootstrap does not add the defaults.
- [ ] **Step 2:** Run `cargo test -p curator-server --test bootstrap`. Expected: FAIL.
- [ ] **Step 3:** Implement the migration and the modules.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): schema, settings, audit, bootstrap`.

---

### Task 6: Auth (tokens, sessions, extractors, login)

**Files:** Create `src/auth/{mod.rs,tokens.rs,session.rs,extract.rs}`; Modify `build_router`; Test: `tests/auth.rs`; Modify `tests/common/mod.rs` so `spawn` creates an admin-scoped token into `admin_token`.

**Interfaces:**
- Produces:
  - `auth::tokens::create(pool, name: &str, scopes: &[Scope], expires_at: Option<DateTime<Utc>>) -> Result<(TokenInfo, String)>`:
    - The token is `cur_` + 40 random base62 chars.
    - Store `hex(sha256(token))`.
  - `auth::tokens::verify(pool, raw: &str) -> Result<Option<Principal>>`:
    - Rejects revoked or expired tokens.
    - Updates `last_used_at` at most once per minute.
  - `auth::tokens::{list, revoke}`.
  - `pub struct Principal { pub actor: String /* "token:<name>" or "admin" */, pub scopes: Vec<Scope> }`. A session principal has `[Admin]`.
  - Extractors:
    - `MaybePrincipal(Option<Principal>)` reads `Authorization`, accepting a raw token or `Bearer <token>`, then falls back to the `curator_session` cookie.
    - Helper `require(p: &Option<Principal>, need: Scope) -> Result<&Principal, AppError>`. No principal gives `Unauthorized` (401). Insufficient scope gives `Forbidden` (403).
    - 401 responses on cargo routes include `WWW-Authenticate: Cargo login_url="{base}/setup"`.
  - Session login: `POST /api/v1/auth/login` (`Login`):
    - Verifies argon2.
    - Sets the cookie `curator_session=<32 random bytes b64url>; HttpOnly; SameSite=Strict; Path=/; Max-Age=604800`. Add `Secure` when the public base starts with `https`.
    - Stores the sha256 of the cookie value.
    - Audits `admin.login`.
    - Wrong password gives 401 after a fixed 500 ms delay.
  - `POST /api/v1/auth/logout` and `GET /api/v1/auth/me` → `Me`.
  - Read access helper: `auth::require_read(state, &MaybePrincipal) -> Result<()>`. It passes when the `require_auth_for_read` setting is false, and otherwise requires `Read`.

- [ ] **Step 1: Failing tests:**
  - `token_scopes_enforced`: a read token calling `GET /api/v1/admin/tokens` gets 403, an admin token gets 200, and no token gets 401. Add a stub `GET /api/v1/admin/tokens` that calls `tokens::list`; Task 12 fills it in.
  - `revoked_token_rejected`
  - `expired_token_rejected`
  - `login_sets_cookie_and_me_works`: log in with the password set via `Config.admin_password = Some("test-pass")` in `spawn`. The cookie then works for `/api/v1/auth/me`.
  - `bad_password_401`
- [ ] **Step 2:** Run `cargo test -p curator-server --test auth`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): tokens, sessions and scope checks`.

---

### Task 7: Blob store

**Files:** Create `src/blob.rs`; tests inline (`#[tokio::test]` with `tempfile`).

**Interfaces:**
- Produces:
  - `#[async_trait] pub trait BlobStore: Send + Sync + Debug`
  - `async fn put_stream(&self, stream: impl Stream<Item = io::Result<Bytes>>, expected_sha256: Option<&str>) -> Result<BlobPut, BlobError>`. Box the stream as `BoxStream<'static, io::Result<Bytes>>` to keep the trait object-safe.
    - Returns `BlobPut { sha256: String, size: u64 }`.
    - On a mismatch, returns `BlobError::ChecksumMismatch { expected, actual }`, and no file remains afterwards.
  - `async fn open(&self, sha256: &str) -> Result<Option<(u64, BoxStream<'static, io::Result<Bytes>>)>>`
  - `async fn exists(&self, sha256: &str) -> bool`
  - `FsBlobStore::new(root: PathBuf)`. Layout: `{root}/blobs/{aa}/{bb}/{sha256}`. Write to `{root}/tmp/<random>`, hash while streaming, fsync, then rename. An existing target is OK (dedupe).
  - Callers also upsert the `blobs` row via `blob::record(pool, &BlobPut)`.

- [ ] **Step 1: Failing tests:**
  - `put_and_open_roundtrip`
  - `put_with_matching_checksum_ok`
  - `put_with_wrong_checksum_leaves_nothing`: check that `tmp/` and `blobs/` contain no files.
  - `put_same_content_twice_dedupes`
- [ ] **Step 2:** Run `cargo test -p curator-server blob`. Expected: FAIL.
- [ ] **Step 3:** Implement, and add `blobs: Arc<dyn BlobStore>` to `AppState`.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): content-addressed blob store`.

---

### Task 8: Publish body parsing (core)

**Files:** Create `crates/core/src/publish.rs`; tests inline.

**Interfaces:**
- Produces:
  - `pub struct PublishRequest { pub meta: PublishMeta, pub crate_bytes: Bytes }`
  - `pub fn parse_publish_body(body: &[u8]) -> Result<PublishRequest, PublishError>`. The body is a `u32 LE` JSON length, then the JSON, then a `u32 LE` crate length, then the crate bytes. Truncated input or trailing bytes are errors.
  - `PublishMeta` holds cargo's fields:
    - `name`, `vers`, `deps: Vec<PublishDep>`, `features`, `links`, `rust_version`
    - Other fields are ignored.
  - `PublishDep` holds:
    - `name`, `version_req`, `features`, `optional`, `default_features`, `target`, `kind`, `registry`, `explicit_name_in_toml`
  - `pub fn to_index_line(meta: &PublishMeta, cksum: &str) -> serde_json::Value`:
    - Dep conversion:
      - When `explicit_name_in_toml` is `Some(alias)`, the index dep has `name = alias` and `package = meta dep name`.
      - Otherwise `name` is the dep name and there is no `package`.
      - `version_req` becomes `req`.
      - `registry` is passed through unchanged, with `null` omitted.
    - Feature split: any feature whose values contain `dep:` or `?/` goes to `features2`, and the line then gets `"v":2`. Everything else stays in `features`.
    - The line gets `yanked: false`.
  - `pub fn version_key(v: &semver::Version) -> String`: the version without build metadata.

- [ ] **Step 1: Failing tests:**
  - `parses_cargo_body`: build a body with a helper `encode(meta_json, crate_bytes)` and check the fields.
  - `rejects_truncated`
  - `rejects_trailing_bytes`
  - `renamed_dep_maps_to_package`
  - `registry_passthrough`: a dep with `"registry":"https://github.com/rust-lang/crates.io-index"` keeps it.
  - `dep_features_go_to_features2`: `{"a":["dep:x"],"b":["c"]}` gives `features == {"b":["c"]}`, `features2 == {"a":["dep:x"]}`, and `v == 2`.
  - `version_key_strips_build`: `"1.0.0+a"` → `"1.0.0"`, and `"1.0.0-alpha.1"` is unchanged.
- [ ] **Step 2:** Run `cargo test -p curator-core publish`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(core): cargo publish body parsing`.

---

### Task 9: Local repository and cargo protocol routes

**Files:**
- Create `src/repos/{mod.rs,local.rs}` and `src/cargo_api/{mod.rs,config_json.rs,index.rs,download.rs,publish.rs,yank.rs,search.rs}`.
- Test: `tests/local_repo.rs`.
- Add helpers to `tests/common/mod.rs`:
  - `publish(app, repo, name, vers, deps_json, token) -> reqwest::Response`, which builds a real `.crate` tarball (tar.gz with `{name}-{vers}/Cargo.toml`) via the `tar`/`flate2` dev-deps.
  - `get_index(app, repo, name, token) -> (StatusCode, String)`.

**Interfaces:**
- Produces:
  - `repos::IndexAnswer` enum:
    - `Found { lines: Vec<serde_json::Value> /* effective yanked applied */, stale: bool }`
    - `NotFound`
    - `Unavailable(String)`
  - `repos::Download` enum:
    - `Blob { sha256: String }`
    - `NotFound`
    - `Unavailable(String)`
  - `repos::local::index(pool, repo: &RepoRow, name_lower: &str) -> Result<IndexAnswer>`:
    - A tombstone (a crates row with no versions) gives `Found { lines: vec![] }`.
    - The cargo route renders `Found` with empty lines as **404**. Precedence still treats it as `Owns` (Task 11 maps `Found` → `Owns`).
  - `repos::local::publish(state, repo: &RepoRow, actor: &str, req: PublishRequest) -> Result<Vec<String> /* warnings */>`:
    - Validates semver.
    - Rejects a duplicate `version_key` (409).
    - Rejects the publish when the normalized name exists with a different `name_lower` (409 `crate name conflicts with existing "<name>"`).
    - Stores the blob, inserts the crates and version rows in one transaction, and audits `crate.publish`.
    - The precedence check is added in Task 11.
  - `repos::local::set_yanked(pool, repo, name_lower, vers, yanked, actor)`.
  - `repos::local::download(pool, repo, name_lower, vers) -> Result<Download>`.
  - Cargo routes in `cargo_api::router() -> Router<AppState>`, mounted at `/r/{repo}`:
    - `GET /index/config.json`:
      - Always unauthenticated.
      - Returns `{"dl":"{base}/r/{repo}/api/v1/crates","api":"{base}/r/{repo}","auth-required":<setting>}`.
    - `GET /index/{*path}`:
      - Uses `parse_index_path`, else 404.
      - Requires read.
      - Sends `ETag: "<sha256 of body, first 32 hex>"` and returns 304 on a matching `If-None-Match`.
      - Sends `Cache-Control: no-cache`.
    - `GET /api/v1/crates/{name}/{version}/download`:
      - Requires read.
      - Streams the blob with `Content-Type: application/x-tar`.
      - Increments `download_counts`.
    - `PUT /api/v1/crates/new`:
      - Requires `Publish`.
      - Body limit `config.max_publish_bytes`; exceeding it gives 413.
      - Response is `{"warnings":{"invalid_categories":[],"invalid_badges":[],"other":[…]}}`.
    - `DELETE /api/v1/crates/{name}/{version}/yank` and `PUT /api/v1/crates/{name}/{version}/unyank` return `{"ok":true}`.
    - `GET /api/v1/crates?q=&per_page=`:
      - Case-insensitive substring match on name.
      - `per_page` default 10, max 100.
      - Response `{"crates":[{"name","max_version","description":""}],"meta":{"total":N}}`.
    - `GET /api/v1/crates/{name}/owners` returns `{"users":[]}`.
    - In this task, a repo of the wrong kind gives 404 `repository kind does not support this operation`. Tasks 10 and 11 add the remote and virtual dispatch.
  - `cargo_api` resolves `{repo}` via `get_repo`. An unknown repo gives 404.

- [ ] **Step 1: Failing tests** (all `#[sqlx::test]`):
  - `config_json_shape`: no token is needed. `dl` ends with `/r/private/api/v1/crates` and `auth-required` is true.
  - `index_requires_auth_by_default`: no token gives 401 and the response has a `WWW-Authenticate` header.
  - `publish_then_index_and_download`:
    - Publish `demo 0.1.0` to `private` with the admin token.
    - The index line has `cksum` equal to the sha256 of the crate bytes and `yanked: false`.
    - The download bytes equal the crate bytes.
  - `index_served_for_mixed_case_name`: publish `Foo_Bar 1.0.0`. `GET /r/private/index/fo/o_/foo_bar` returns 200 and the line has `"name":"Foo_Bar"`.
  - `publish_rejects_normalized_duplicate`: after `Foo_Bar`, publishing `foo-bar 2.0.0` gives 409.
  - `publish_rejects_duplicate_version`
  - `publish_rejects_build_metadata_duplicate`: `1.0.0+a` then `1.0.0+b` gives 409.
  - `download_prerelease`: `1.0.0-alpha.1` publishes and downloads.
  - `publish_over_limit_returns_413`: spawn with `max_publish_bytes = 1024`.
  - `yank_and_unyank`: the index reflects `yanked: true`, then `false`. A read token trying to yank gets 403.
  - `etag_304`
  - `search_finds_published`
  - `anonymous_read_when_setting_disabled`: `settings::put` with `require_auth_for_read: false`, then the index returns 200 with no token.
- [ ] **Step 2:** Run `cargo test -p curator-server --test local_repo`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): local registry with cargo sparse protocol`.

---

### Task 10: Upstream client and remote repository

**Files:**
- Create `src/repos/{upstream.rs,remote.rs,singleflight.rs}`.
- Modify the `cargo_api` dispatch.
- Test: `tests/remote_repo.rs`. It uses `wiremock` as the fake upstream. The upstream serves `/config.json` with `{"dl":"<mock>/dl"}` and `/se/rd/serde` index files. Create the remote repo in the test with `upstream_index_url = <mock>/`.

**Interfaces:**
- Produces:
  - `repos::upstream::Upstream::fetch_index(&self, index_url: &Url, name_lower: &str, etag: Option<&str>, last_modified: Option<&str>) -> Result<UpstreamIndex, UpstreamError>`:
    - Returns `UpstreamIndex::Modified { body: String, etag: Option<String>, last_modified: Option<String> }`, `UpstreamIndex::NotModified`, or `UpstreamIndex::NotFound`.
    - Upstream 404 and 410 both mean `NotFound`.
    - Network errors, 5xx, and 429 mean `UpstreamError`.
  - `Upstream::dl_template(&self, index_url) -> Result<String>`: fetches and caches `config.json` in memory for 1 h.
  - `pub fn download_url(template: &str, name: &str, vers: &str, cksum: &str) -> String`:
    - Replaces the markers `{crate}`, `{version}`, `{prefix}`, `{lowerprefix}`, and `{sha256-checksum}`.
    - If no marker is present, appends `/{crate}/{version}/download`.
    - `{prefix}` is `index_path` without the final segment.
  - `repos::singleflight::SingleFlight`:
    - `async fn run<F, T>(&self, key: (i64, String), f: F) -> T`, where `F: Future<Output = T>` and `T: Clone`.
    - Uses `DashMap<key, Arc<tokio::sync::Mutex<()>>>`. Late arrivals wait on the lock, then re-read the state from the DB instead of sharing the result.
    - Store it in `AppState`.
  - `repos::remote::index(state, repo: &RepoRow, name_lower: &str) -> Result<IndexAnswer>`, implementing the spec's "Remote repository behaviour" exactly:
    1. **Fresh state** (`ok` within `metadata_ttl`, or `not_found` within `negative_ttl`) is served from the DB.
    2. **Otherwise revalidate under single-flight:**
       - **200:** For each parsed line, upsert by `(crate, version_key)`. New rows store `index_line` as the raw value, `cksum` from the line, and `upstream_yanked` from the line's `yanked`. Existing rows update `upstream_yanked` only when `mirror_upstream_yanks` is set. Versions missing upstream are kept. Skipped malformed lines are logged at `warn` with the count. The state becomes `ok`.
       - **304:** Only bump `last_checked_at`.
       - **404:** Set state `not_found`, and return `NotFound` if no rows exist. Existing rows (upstream deleted the crate) are still served as `Found`.
       - **Error:** Set `status = error` and `last_error`; leave `last_ok_status` unchanged (it is written on every 200 → `ok` and 404 → `not_found`).
         - If rows exist: `Found { stale: true }`.
         - Else, if `last_ok_status = 'not_found'`: `NotFound` (stale negative trusted).
         - Else: `Unavailable`.
         - **Error backoff:** while `status = error` and `last_checked_at` is under 30 s old, skip upstream and answer with these same error rules (an outage must not cost every request a full upstream timeout). Upstream client uses a 5 s connect timeout and `upstream_timeout_secs` total.
    - Served lines use the effective yanked value, `coalesce(yank_override, upstream_yanked)`, applied with `set_yanked`.
  - `repos::remote::download(state, repo, name_lower, vers) -> Result<Download>`:
    - A present blob is served directly.
    - Otherwise, look up the version row, which must exist; call `index` first if needed.
    - Fetch the `download_url`, then `put_stream` with `expected_sha256 = cksum`.
    - On a mismatch, return 502 `checksum mismatch for <name> <vers>` and store nothing.
    - On success, set `blob_sha256` and `fetched_at`.
    - Upstream down with no blob gives 503.
  - `repos::remote::set_yank_override(pool, repo, name_lower, vers, Option<bool>, actor)`: audits `crate.yank_override`.
  - Cargo route dispatch for kind remote:
    - Index and download go through the functions above.
    - Publish gives 405 in cargo error format.
    - Yank/unyank set the override and require `Admin`.
    - Search covers cached crates only.

- [ ] **Step 1: Failing tests:**
  - `miss_fetches_and_caches`: first GET, then a second GET within the TTL. Wiremock `expect(1)` holds.
  - `revalidates_with_etag_after_ttl`:
    - Set `metadata_ttl_secs = 0`.
    - The second request sends `If-None-Match`, the mock returns 304, and the body is unchanged.
  - `upstream_down_serves_stale`: after caching, the mock returns 500 and the index still returns 200.
  - `upstream_down_no_cache_returns_503`
  - `stale_not_found_trusted_during_outage`: a 404 is cached with `negative_ttl_secs = 0`, then the mock returns 500. `remote::index` returns `NotFound` (call the function directly).
  - `upstream_404_returns_404`
  - `download_verifies_checksum`:
    - The good bytes are stored and the second download hits no upstream.
  - `download_checksum_mismatch_502_and_nothing_stored`
  - `upstream_yank_mirrored`
  - `upstream_yank_not_mirrored_when_disabled`
  - `yank_override_wins`
  - `upstream_removed_version_kept`
  - `malformed_upstream_line_is_skipped`
  - `concurrent_misses_fetch_upstream_once`: 20 parallel GETs while wiremock has `expect(1)` and a 200 ms delay. All return 200.
  - `download_url_markers`: a unit test in `upstream.rs`.
    - Template `"https://x/{crate}/{version}/{prefix}/{lowerprefix}/{sha256-checksum}"`, input `Serde`, `1.0.0`, `abc`, gives `https://x/Serde/1.0.0/Se/rd/se/rd/abc`.
    - Template `"https://x/crates"` gives `https://x/crates/Serde/1.0.0/download`.
- [ ] **Step 2:** Run `cargo test -p curator-server --test remote_repo`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): crates.io pull-through remote repository`.

---

### Task 11: Virtual repository, precedence-aware publish, tombstones

**Files:**
- Create `src/repos/virtual_.rs`.
- Modify `repos/local.rs` (precedence check), the cargo dispatch, and `repos/mod.rs`.
- Test: `tests/virtual_repo.rs`. It uses wiremock for the `crates-io` member. Point the bootstrap `crates-io` repo at the mock by updating its settings in the test.

**Interfaces:**
- Consumes: `curator_core::precedence::{MemberState, decide, resolve_owner}`, `local::index`, `remote::index`.
- Produces:
  - `repos::member_index(state, member: &RepoRow, name_lower) -> Result<IndexAnswer>`: dispatches on kind. Calling it with a virtual member is an internal error.
  - `fn member_state(a: &IndexAnswer) -> MemberState`: `Found` → `Owns`, `NotFound` → `Absent`, `Unavailable` → `Unavailable`.
  - `repos::virtual_::resolve(state, v: &RepoRow, name_lower) -> Result<VirtualResolution>`:
    - Walks members lazily using `decide`.
    - Returns `VirtualResolution { owner: Option<(RepoRow, IndexAnswer)>, fail_closed_at: Option<RepoRow> }`.
  - `repos::virtual_::explain(state, v, name_lower) -> Result<ResolveResult>`:
    - Queries **all** members.
    - Members after the decisive one are reported with their real state.
    - Sets `multiple_members_have_name`.
  - Cargo routes for kind virtual:
    - **Index:** serve the owner's lines. Owner `Found` with empty lines (a tombstone) gives 404. Fail-closed gives 503 `upstream for "<member>" unavailable and "<name>" not cached`. No owner gives 404.
    - **Download:** resolve, then delegate to the owner's `download`.
    - **Publish:** if `default_publish_target` is set, delegate to `local::publish` on that repo. Otherwise return 405.
    - **Yank/unyank:** resolve the owner. A local owner gets a real yank (`Publish`). A remote owner gets an override (`Admin`).
    - **Search:** union across members, de-duplicated by `name_lower` with the first member winning.
  - Precedence check in `local::publish`, run before storing:
    - For every virtual repo containing this local repo, walk the members ranked **above** it.
    - Any `Owns` → 409 `"<name>" is owned by higher-precedence repository "<member>" in virtual "<v>"`.
    - Any `Unavailable` → 503 `cannot verify name ownership: upstream "<member>" unavailable`.
    - For each member ranked **below** it that `Owns` the name → warning `"<name>" also exists in "<member>"; this publish shadows it in virtual "<v>"`.
  - `repos::local::delete_version(pool, repo, name_lower, vers, actor)`: keeps the `crates` row, which becomes a tombstone when no versions remain. Audits.
  - `repos::local::release_name(pool, repo, name_lower, actor)`: deletes the crates row and all its versions. Audits.

- [ ] **Step 1: Failing tests:**
  - `local_first_owns_name`:
    - The mock upstream also has `demo`.
    - Publish `demo` to private.
    - The virtual `rust` index returns the private lines only.
    - Check the cksum and that there is exactly one line.
  - `falls_through_to_remote`: a name only upstream is served from crates-io via `/r/rust/`.
  - `remote_first_owns_name`: set members `[crates-io, private]`. A name in both is served from upstream.
  - `fail_closed_when_higher_remote_unavailable`: members `[crates-io, private]`, the mock returns 500, and the name is not cached. Expect 503 even though private has the name.
  - `stale_negative_falls_through_during_outage`:
    - Members are `[crates-io, private]`.
    - The upstream 404 for `secret` is cached first, with `negative_ttl_secs = 0`.
    - Then the mock returns 500.
    - `/r/rust` serves the private `secret`.
  - `publish_via_virtual_goes_to_target`
  - `publish_refused_when_higher_member_owns`: members `[crates-io, private]`, the upstream has `demo`, and publishing to `private` gives 409.
  - `publish_shadow_warning_when_lower_member_has_name`: the warning appears in the `other` list.
  - `tombstone_keeps_ownership`:
    - Publish `demo` to private and delete its only version.
    - `/r/rust` index for `demo` gives 404, while the upstream has `demo`.
    - After `release_name`, the upstream version is served.
  - `yank_via_virtual_routes_to_local_owner`
  - `explain_reports_all_members`: `owner == "private"` and `multiple_members_have_name == true`.
- [ ] **Step 2:** Run `cargo test -p curator-server --test virtual_repo`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): virtual repositories with fail-closed precedence`.

---

### Task 12: Admin JSON API + OpenAPI

**Files:** Create `src/admin/*.rs`; Test: `tests/admin_api.rs`.

All routes are under `/api/v1/admin` and require `Admin` (a token or the session cookie). Each mutation writes an audit entry.

**Routes** (request and response types are the `curator_core::api` DTOs):
- Repositories:
  - `GET /repos` → `Vec<Repo>`
  - `POST /repos` (`CreateRepo`) → 201 `Repo`. Name rule: `^[a-z0-9][a-z0-9-]{0,62}$`. A duplicate gives 409.
  - `GET /repos/{name}` → `Repo`
  - `PATCH /repos/{name}` (`UpdateRepo`). A `default_publish_target` must be a local member, else 400.
  - `DELETE /repos/{name}`: 409 if the repo is a member of any virtual repo. Blobs are not deleted.
  - `PUT /repos/{name}/members` (`SetMembers`):
    - Virtual repos only.
    - Members must exist, must be non-virtual, and must have no duplicates.
    - Rewrites the positions in one transaction.
    - If the publish target is removed, it is cleared.
    - Audit details: `{before, after}`.
- Crates:
  - `GET /crates?q=&repo=&page=&per_page=` → `Page<CrateSummary>`
  - `GET /repos/{name}/crates/{crate}` → `CrateDetail`. For a virtual repo, it returns the owner's detail with `repo` set to the owner.
  - `PUT /repos/{name}/crates/{crate}/versions/{vers}/yank-override` (`YankOverride`). Remote repos only.
  - `DELETE /repos/{name}/crates/{crate}/versions/{vers}`. Local repos only, using `local::delete_version`.
  - `DELETE /repos/{name}/crates/{crate}` → `release_name`. Local repos only.
- `GET /resolve/{virtual}/{crate}` → `ResolveResult`
- Tokens:
  - `GET /tokens` → `Vec<TokenInfo>`
  - `POST /tokens` (`CreateToken`) → 201 `CreatedToken`
  - `DELETE /tokens/{id}`
- Settings:
  - `GET /settings` → `Settings`
  - `PUT /settings`: `public_url`, if set, must parse as an http(s) URL.
- `GET /stats` → `Stats`. Blob bytes come from `sum(blobs.size)`. Upstream health comes from the latest `remote_index_state` row per remote repo.
- `GET /audit?page=&per_page=&action=` → `Page<AuditEntry>`, newest first.
- `GET /api/openapi.json`: unauthenticated. Generated with utoipa from annotated handlers, and it includes the auth routes.

- [ ] **Step 1: Failing tests:**
  - `repo_crud_roundtrip`
  - `create_repo_validates_name`
  - `delete_member_repo_conflicts`
  - `set_members_reorders_and_audits`: the audit entry has action `virtual.members` and its details contain before and after.
  - `set_members_rejects_virtual_member`
  - `publish_target_must_be_local_member`
  - `crate_detail_shows_effective_yank`
  - `yank_override_on_local_rejected_400`
  - `tokens_create_list_revoke`: the created token works on `/r/private/index/config.json`. After revoke, the index gives 401.
  - `settings_put_validates_url`
  - `stats_counts`
  - `audit_paging`
  - `openapi_lists_admin_paths`: the JSON has paths `/api/v1/admin/repos` and `/api/v1/admin/resolve/{virtual}/{crate}`.
- [ ] **Step 2:** Run `cargo test -p curator-server --test admin_api`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): admin API and OpenAPI spec`.

---

### Task 13: Static UI serving

**Files:** Create `src/static_ui.rs`; Test: `tests/health.rs` (add cases).

**Interfaces:**
- Produces:
  - When `config.static_dir` is set:
    - Serve files with `tower_http::services::ServeDir`.
    - Fall back to `index.html` for unknown paths not under `/api`, `/r`, `/healthz`, or `/readyz`.
    - Hashed assets under `/_nuxt/` get `Cache-Control: public, max-age=31536000, immutable`. `index.html` gets `no-cache`.
  - When `static_dir` is unset, `/` returns a small text page: `curator-server: UI not built; see /api/openapi.json`.

- [ ] **Step 1: Failing tests:**
  - `serves_static_and_spa_fallback`: a temp dir with `index.html` containing `HELLO` and `_nuxt/a.js`.
    - `/` returns `HELLO`.
    - `/repos/rust` returns `HELLO`.
    - `/_nuxt/a.js` has the immutable header.
    - `/api/v1/nope` returns 404 JSON, not `HELLO`.
  - `no_static_dir_message`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run the tests. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): serve built UI with SPA fallback`.

---

### Task 14: End-to-end with real cargo, Dockerfile

**Files:** Create `scripts/e2e.sh`, `Dockerfile`, and `.dockerignore`; Modify `justfile` (`e2e` and `image` recipes); Create `README.md` sections "Quick start" and "Cargo setup" (replace the existing 2-line README, keeping its tagline).

**e2e.sh** (bash, `set -euo pipefail`; requires the dev DB and network access to crates.io):
1. Create a fresh database `curator_e2e`, dropping it first if it exists, and a temp `data_dir`.
2. Start `curator-server` on `127.0.0.1:18080` with `CURATOR_ADMIN_PASSWORD=e2e` and `public_url=http://127.0.0.1:18080`, then wait for `/readyz`.
3. Get an admin token: log in for a cookie, then `POST /api/v1/admin/tokens`.
4. Use a temp `CARGO_HOME` whose `config.toml` matches the spec's client setup snippet: registry `curator`, index `sparse+http://127.0.0.1:18080/r/rust/index/`, and `replace-with`. Then run `cargo login --registry curator <token>`.
5. Run `cargo new e2e-lib --lib`, add `itoa = "1"` as a dependency, and run `cargo publish --registry curator --allow-dirty`. Expect success. This proves crates.io deps resolve through the replacement.
6. Run `cargo new e2e-app` with a plain `e2e-lib = "0.1"` dependency, then `cargo build`. Expect success.
7. Run `cargo yank --registry curator e2e-lib --version 0.1.0`. Expect success.
8. Simulate an outage:
   - `PATCH` the `crates-io` repo's `upstream_index_url` to `http://127.0.0.1:9/`.
   - Wipe `CARGO_HOME/registry`.
   - Run `cargo fetch` in `e2e-app`. Expect success: the lockfile pins the yanked `e2e-lib` and the cached `itoa`.
9. Print `E2E OK`, then kill the server and drop the database (trap on exit).

**Dockerfile:**
- Stage `rust`: `rust:1.100-slim`, building `curator-server` in release mode.
- Stage `ui`: a placeholder `FROM scratch AS ui` with an empty `/dist`. Plan 3 replaces it with the Node build.
- Final stage: `gcr.io/distroless/cc-debian12`. Copy the binary and `/dist` to `/app/ui`. Set `CURATOR_STATIC_DIR=/app/ui`, `CURATOR_DATA_DIR=/data`, and `CURATOR_LISTEN_ADDR=0.0.0.0:8080`. `EXPOSE 8080`, `VOLUME /data`.

- [ ] **Step 1:** Write `scripts/e2e.sh` and run `just e2e`. Expected: it fails at the first gap, or prints `E2E OK` if everything already works. Fix any server bug it reveals by writing a failing integration test first in the matching `tests/*.rs`, then fixing the code.
- [ ] **Step 2:** Run `just e2e` again. Expected: the output ends with `E2E OK`.
- [ ] **Step 3:** Write the Dockerfile and run `podman build -t curator:dev .`. Expected: the build succeeds. Then run the image with `podman run --rm --network host -e CURATOR_DATABASE_URL=$DATABASE_URL curator:dev` and check that `curl :8080/healthz` returns `ok`.
- [ ] **Step 4:** Write the README quick start: `just db-up`, `just server`, where to find the generated admin password, and the cargo config snippet. Include the 1.74 minimum and the `--registry` note from the spec.
- [ ] **Step 5:** Run `just lint && just test`. Expected: everything passes.
- [ ] **Step 6:** Commit with message `feat: real-cargo e2e test, Dockerfile, README`.
