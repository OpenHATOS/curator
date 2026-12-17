# Curation Policies, RustSec Sync and Dependency Graph Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Curator refuses to serve crate versions that RustSec advisories or age/maintenance rules flag, with a 403 that says why, and stores a dependency graph of cached versions.

**Architecture:** A new `curation` module in `curator-server`. Rules are pure Rust functions over a `Facts` struct. An engine loads facts from Postgres once per crate, evaluates the rules, and applies waivers and dry-run mode. `repos::remote::index` and `repos::remote::download` call the engine, so virtual repos get enforcement through their owning member. Advisories sync from the RustSec GitHub tarball into Postgres.

**Tech Stack:** Rust, axum, sqlx (Postgres), semver, reqwest, tar/flate2, wiremock and `#[sqlx::test]` for tests, Nuxt UI for the web page, clap for the CLI.

**Spec:** `docs/superpowers/specs/2026-12-16-curation-policies-design.md` (projects 1 and 2). Numbers in parentheses like "(decision 18)" refer to that file.

## Global Constraints

- Policies apply to **remote** repos only; local repos are never gated.
- Defaults: `immature` 2 days, `stale` 18 months, `single_version` on, `vulnerable` on, `unmaintained` on, `unsound` does not block, CVE relaxation on with no minimum CVSS.
- `stale` only looks at the highest non-prerelease version whose effective yank state (`COALESCE(yank_override, upstream_yanked)`) is not yanked.
- Block response: HTTP **403**, detail text names every reason, e.g. `curator: serde_yaml 0.9.34 blocked: unmaintained (RUSTSEC-2024-0320)`, plus header `X-Curator-Policy: <rule>,<rule>`.
- Blocked versions stay in the index, with `"yanked": true`. Stored `index_line` is never rewritten.
- Unknown publish date: `immature` uses `first_seen_at`; `stale` does not block (decision 18).
- Database failure during evaluation is a 500, never allow-by-default.
- Cold download with no cached index and a failed index fetch returns 503.
- `audit_log` gets one row when a version's verdict changes, not one per request.
- Admin endpoints use the existing admin scope (`admin_actor`) for writes and `reader` for reads.
- Advisory sync failure keeps the last good data and never disables enforcement.
- Graph queries cap depth at 10 and guard against cycles.
- Run `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo test --workspace` (needs `just db-up`) before every commit; the workspace denies clippy warnings.

## Review Focus

- Existing cached versions after the migration must not look "just seen" (a 2-day block on every old version after deploy). Task 1 backfills `first_seen_at` to epoch and tests it.
- Advisory package names use `_` or `-` as published; index names normalise differently. Match on the normalised name. Task 2.
- Withdrawn advisories must never block. Task 2.
- Prerelease versions (`1.0.0-rc.1`) against `patched = [">=1.0.0"]`. Task 2.
- A crate whose every version is blocked still yields an index with all versions yanked, and a pinned download of a cached blob is still 403. Task 8.
- Expired or revoked waivers and dry-run rules must not change index output or downloads. Tasks 6 and 8.
- A virtual repo where a local member owns the name is never gated. Task 8.

## File Structure

Create in `crates/server/src/curation/`:
- `mod.rs`: shared types (`RuleId`, `Mode`, `RuleConfig`, `Reason`, `Verdict`) and re-exports.
- `settings.rs`: load and save `policy_rules`.
- `advisory.rs`: parse a RustSec advisory file, version matching (pure).
- `sync.rs`: tarball download, parse, upsert, background loop.
- `dates.rs`: crates.io publish-date lookup and `first_seen_at` fallback.
- `rules.rs`: the five pure rules and CVE relaxation (pure).
- `waivers.rs`: waiver storage and matching.
- `engine.rs`: fact loading, `evaluate_crate`, `evaluate`, decision log.
- `graph.rs`: `version_deps` writes, backfill, queries.

Create `crates/server/migrations/0005_curation.sql`, `crates/server/src/admin/curation.rs`, `crates/cli/src/cmd/curation.rs`, `web/app/pages/curation.vue`, `crates/server/tests/curation.rs`. Modify `lib.rs`, `config.rs`, `state.rs`, `error.rs`, `repos/mod.rs`, `repos/remote.rs`, `repos/virtual_.rs`, `repos/local.rs`, `cargo_api/download.rs`, `admin/mod.rs`, `admin/openapi.rs`, `crates/core/src/api.rs`, `main.rs`, `Cargo.toml`.

---

### Task 1: Schema, shared types and rule settings

**Files:**
- Create: `crates/server/migrations/0005_curation.sql`, `crates/server/src/curation/mod.rs`, `crates/server/src/curation/settings.rs`
- Modify: `crates/server/src/lib.rs` (add `pub mod curation;`)
- Test: unit tests in `settings.rs`; `crates/server/tests/curation.rs` (create)

**Interfaces:**
- Produces (all in `curation`):
  - `enum RuleId { Vulnerable, Unmaintained, Stale, SingleVersion, Immature }` with `as_str(self) -> &'static str` (`"vulnerable"`, `"unmaintained"`, `"stale"`, `"single_version"`, `"immature"`) and `parse(&str) -> Option<Self>`.
  - `enum Mode { Enforce, DryRun }` (`"enforce"`, `"dry_run"`).
  - `struct RuleConfig { rule: RuleId, enabled: bool, mode: Mode, params: serde_json::Value }`.
  - `struct Reason { rule: RuleId, message: String, advisory_id: Option<String>, url: Option<String>, used_fallback_date: bool }`.
  - `struct Verdict { blocked: Vec<Reason>, dry_run: Vec<Reason>, waived: Vec<Reason> }` with `is_blocked(&self) -> bool` and `detail(&self, crate_name: &str, version: &str) -> String` building the 403 text from the Global Constraints.
  - Typed params structs with `Default` = spec defaults: `ImmatureParams { min_age_days: i64 = 2, relax_cve: bool = true, relax_min_cvss: Option<f32> = None }`, `StaleParams { max_age_months: i64 = 18 }`, `VulnerableParams { include_unsound: bool = false }`.
  - `settings::load_all(pool: &PgPool) -> Result<Vec<RuleConfig>>` and `settings::save(pool: &PgPool, cfg: &RuleConfig) -> Result<()>`.

Migration contents (spec "Data model"): tables `advisories`, `advisory_sync_state`, `policy_rules` (seeded with the five rules, all `enabled = true`, `enforce`, default params), `policy_waivers`, `version_deps`, `policy_decisions`; columns `crate_versions.first_seen_at timestamptz NOT NULL DEFAULT now()` and `crate_versions.published_source text NULL`. Existing rows get `first_seen_at = 'epoch'`. Publish dates reuse `crate_versions.published_at` (this resolves the spec's builder choice).

- [ ] **Step 1: Write failing tests**
  - `rule_id_round_trips_strings`: every `RuleId` parses back from `as_str`.
  - `defaults_match_spec`: `ImmatureParams::default().min_age_days == 2`, `StaleParams::default().max_age_months == 18`, `VulnerableParams::default().include_unsound == false`.
  - `verdict_detail_names_all_reasons`: two reasons, one with advisory id `RUSTSEC-2024-0320`, give `curator: serde_yaml 0.9.34 blocked: unmaintained (RUSTSEC-2024-0320); single_version`.
  - In `tests/curation.rs` with `#[sqlx::test]`: `migration_seeds_five_enabled_rules` (five rows from `settings::load_all`, all enabled and enforcing) and `new_versions_get_recent_first_seen` (a row inserted after migration has `first_seen_at` within the last minute) and `migration_backfills_existing_rows_to_epoch` (read `0005_curation.sql` with `include_str!` and assert it contains the `UPDATE crate_versions SET first_seen_at = 'epoch'` statement, since `#[sqlx::test]` migrates before the test body can insert old rows).
- [ ] **Step 2: Run** `cargo test -p curator-server curation` — expect compile failure (module missing).
- [ ] **Step 3: Implement** the migration, the types, `settings::load_all`/`save` (upsert on `rule`), and `mod curation`. `Verdict::detail` joins reasons with `; `, formatting each as `<rule>` plus ` (<advisory_id>)` when present.
- [ ] **Step 4: Run** `cargo test -p curator-server curation` — expect PASS.
- [ ] **Step 5: Commit** `feat(curation): schema, shared types and rule settings`.

---

### Task 2: RustSec advisory parsing and version matching

**Files:**
- Create: `crates/server/src/curation/advisory.rs`
- Modify: `crates/server/Cargo.toml` (add `toml = "…"` latest)
- Test: unit tests in `advisory.rs`

**Interfaces:**
- Produces:
  - `enum AdvisoryKind { Vulnerability, Unmaintained, Unsound, Notice }`.
  - `struct Advisory { id: String, crate_name_lower: String, normalized_name: String, kind: AdvisoryKind, aliases: Vec<String>, title: String, description: String, date: String, withdrawn: bool, cvss: Option<String>, cvss_score: Option<f32>, patched: Vec<String>, unaffected: Vec<String>, url: Option<String> }`.
  - `parse_advisory(text: &str) -> Result<Advisory>`: the file is Markdown whose first fenced ```` ```toml ```` block holds `[advisory]` and `[versions]`; the rest is the description. No `informational` key means `Vulnerability`; `informational = "unmaintained" | "unsound" | "notice"` map to the others; `withdrawn` present means `withdrawn = true`.
  - `Advisory::affects(&self, v: &semver::Version) -> bool`: false when withdrawn, or when `v` satisfies any `patched` or `unaffected` requirement; true otherwise.
  - `Advisory::fixes(&self, v: &semver::Version) -> bool`: `v` satisfies a `patched` requirement.
  - `normalize_crate_name(&str) -> String` (lowercase, `_` to `-`), matching how index names are keyed in `crates.normalized_name`.
- CVSS score: compute from the vector with the `cvss` crate, `None` when absent or unparsable.

- [ ] **Step 1: Write failing tests** with a small fixture string per case:
  - `parses_vulnerability_without_informational`, `parses_unmaintained`, `parses_unsound`.
  - `withdrawn_advisory_never_affects` (any version).
  - `affects_respects_patched`: `patched = [">=0.9.4"]`: `0.9.3` affected, `0.9.4` not.
  - `affects_respects_unaffected`: `unaffected = ["<0.5.0"]`: `0.4.9` not affected.
  - `prerelease_below_patched_is_affected`: `1.0.0-rc.1` against `patched = [">=1.0.0"]` is affected.
  - `name_normalization_matches_dash_and_underscore`: `serde_yaml` and `serde-yaml` give the same `normalized_name`.
  - `fixes_true_only_for_patched_versions`.
- [ ] **Step 2: Run** `cargo test -p curator-server advisory` — FAIL.
- [ ] **Step 3: Implement** with the `toml` crate for the front matter, `semver::VersionReq` for requirements. Skip, with a `tracing::warn!`, requirements that fail to parse (treated as not matching).
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(curation): parse RustSec advisories and match versions`.

---

### Task 3: Advisory sync

**Files:**
- Create: `crates/server/src/curation/sync.rs`
- Modify: `crates/server/Cargo.toml` (make `flate2` and `tar` non-optional; keep the `testing` feature compiling), `config.rs` (add `advisory_db_url: Url` default `https://codeload.github.com/rustsec/advisory-db/tar.gz/refs/heads/main`, `advisory_sync_interval_secs: u64` default `21600`, `0` disables the loop), `state.rs` (add `pub advisory_sync: SingleFlight`), `main.rs` (spawn the loop), `testing.rs` (point `advisory_db_url` at a mock and set the interval to 0).
- Test: `crates/server/tests/curation.rs`

**Interfaces:**
- Consumes: `advisory::parse_advisory` (Task 2).
- Produces:
  - `sync::sync_once(state: &AppState) -> Result<SyncOutcome>` with `SyncOutcome { advisories: usize, changed: bool }`. Single-flights on `state.advisory_sync`. Sends `If-None-Match` from `advisory_sync_state.commit` (the ETag); a 304 gives `changed = false`.
  - `sync::spawn_loop(state: AppState)`: runs once at startup if `advisory_sync_state` has no row, then every `advisory_sync_interval_secs`.
  - `sync::status(pool: &PgPool) -> Result<Option<SyncStatus>>` with `SyncStatus { synced_at, status, error: Option<String>, advisory_count: i64 }`.
- Only files matching `crates/<name>/RUSTSEC-*.md` inside the tarball are parsed (the archive has a top-level directory prefix). One bad file is skipped with a warning and does not fail the sync. Advisories absent from the new snapshot are deleted, all in one transaction. On any failure, `advisory_sync_state` records `status = 'error'` and the old rows stay.

- [ ] **Step 1: Write failing tests** (build an in-memory tar.gz with the `testing` feature's `tar`/`flate2`, serve it from wiremock):
  - `sync_stores_advisories`: two advisories in, two rows out, `status() == ok`.
  - `sync_removes_advisories_missing_from_next_snapshot`.
  - `sync_keeps_data_when_upstream_fails`: second sync returns 500; rows unchanged; `status.error` is set.
  - `sync_skips_malformed_file`: one bad file, the rest stored.
  - `sync_uses_etag`: second call with a 304 mock reports `changed == false`.
- [ ] **Step 2: Run** `cargo test -p curator-server --test curation sync` — FAIL.
- [ ] **Step 3: Implement.** Use `reqwest` (generic user agent `curator`), `flate2::read::GzDecoder` plus `tar::Archive` on the bytes in `spawn_blocking`.
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(curation): sync the RustSec advisory database`.

---

### Task 4: Publish dates

**Files:**
- Create: `crates/server/src/curation/dates.rs`
- Modify: `config.rs` (`crates_io_api_url: Option<Url>`, `publish_date_timeout_secs: u64` default 3), `repos/remote.rs` (call after `store_index` stores new versions), `testing.rs`
- Test: `crates/server/tests/curation.rs`

**Interfaces:**
- Produces: `dates::ensure_dates(state: &AppState, repo: &RepoRow, name_lower: &str) -> Result<()>`. If any `crate_versions` row of the crate has `published_at IS NULL`, fetch `GET {api}/api/v1/crates/{name}` once (single-flighted per crate, header `User-Agent: curator`), and set `published_at` and `published_source = 'crates_io'` from each version's `created_at` (match on `num`). Timeout is `publish_date_timeout_secs`. Any failure is logged and returns `Ok(())` (decision 18: the fallback handles it).
- The lookup runs only when `crates_io_api_url` is set, or the repo's `upstream_index_url` is the default `https://index.crates.io/`; the default API URL is `https://crates.io`.

- [ ] **Step 1: Write failing tests:**
  - `fetches_dates_for_new_versions`: index with two versions; mock API returns `created_at` for both; rows get `published_at` and source `crates_io`.
  - `api_failure_leaves_dates_null_and_returns_ok`.
  - `api_is_called_once_for_concurrent_requests` (wiremock `.expect(1)` with two concurrent calls).
  - `skips_lookup_for_non_crates_io_upstream`.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement** and call `ensure_dates` from `remote::index`'s store path (after commit, so it never holds the transaction open).
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(curation): look up crate publish dates`.

---

### Task 5: Pure rules

**Files:**
- Create: `crates/server/src/curation/rules.rs`
- Test: unit tests in `rules.rs`

**Interfaces:**
- Consumes: `Advisory`, `AdvisoryKind` (Task 2), `RuleConfig`, `Reason`, param structs (Task 1).
- Produces:
  - `struct VersionFact { version: semver::Version, yanked: bool, published_at: Option<DateTime<Utc>>, first_seen_at: DateTime<Utc> }`.
  - `struct Facts { crate_name: String, versions: Vec<VersionFact>, advisories: Vec<Advisory>, now: DateTime<Utc> }`.
  - `evaluate_rules(facts: &Facts, target: &semver::Version, configs: &[RuleConfig]) -> Vec<(RuleId, Mode, Reason)>`: one entry per rule that fires for `target`, skipping disabled rules. The `Mode` is the rule's mode.
- Semantics (spec "Rule semantics"): `vulnerable` = non-withdrawn `Vulnerability` (plus `Unsound` when `include_unsound`) advisory with `affects`; `unmaintained` = non-withdrawn `Unmaintained` advisory with `affects`; `stale` = `target` is the highest non-yanked non-prerelease version, `published_at` is known, and older than `max_age_months` (30.44-day months are fine); `single_version` = `facts.versions.len() == 1`; `immature` = age since `published_at.unwrap_or(first_seen_at)` is under `min_age_days` (set `used_fallback_date` when the fallback is used), unless relaxed. Relaxation: `relax_cve` and some advisory with `fixes(target)` whose `affects` is true for at least one *other* version in `facts.versions`, and (when `relax_min_cvss` is set) `cvss_score >= relax_min_cvss`.

- [ ] **Step 1: Write failing tests** (pure, fixed `now`):
  - `vulnerable_blocks_affected_version_only`, `vulnerable_ignores_unsound_by_default`, `vulnerable_includes_unsound_when_param_set`, `withdrawn_does_not_fire`.
  - `unmaintained_fires_on_unmaintained_advisory`.
  - `stale_fires_only_for_latest_stable_version_older_than_18_months`, `stale_does_not_fire_for_older_versions_of_active_crate`, `stale_ignores_prerelease_as_latest`, `stale_ignores_yanked_latest`, `stale_does_not_fire_with_unknown_date`.
  - `single_version_fires_for_one_version_crate_even_if_yanked`.
  - `immature_fires_within_two_days`, `immature_uses_first_seen_when_date_unknown_and_flags_fallback`, `immature_not_fired_after_two_days`.
  - `cve_relaxation_lifts_immature_when_new_version_fixes_cached_vulnerable_version`, `cve_relaxation_respects_min_cvss`, `cve_relaxation_off_when_param_false`, `relaxation_does_not_apply_without_a_cached_affected_version`.
  - `disabled_rule_never_fires`.
- [ ] **Step 2: Run** `cargo test -p curator-server rules` — FAIL.
- [ ] **Step 3: Implement** as plain functions; no I/O.
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(curation): pure policy rules`.

---

### Task 6: Waivers

**Files:**
- Create: `crates/server/src/curation/waivers.rs`
- Test: `crates/server/tests/curation.rs` and unit tests for matching

**Interfaces:**
- Produces:
  - `struct Waiver { id: i64, repo_id: i64, crate_name_lower: String, version_req: Option<String>, rule: Option<RuleId>, reason: String, created_by: String, created_at, expires_at: Option<DateTime<Utc>>, revoked_at: Option<DateTime<Utc>> }`.
  - `waivers::create(pool, new: NewWaiver, actor: &str) -> Result<Waiver>` where `NewWaiver { repo_id, crate_name_lower, version_req: Option<String>, rule: Option<RuleId>, reason: String, expires_at: Option<DateTime<Utc>> }`; rejects an empty `reason` and an unparsable `version_req` with an error the admin API maps to 400; writes an audit entry `curation.waiver.create`.
  - `waivers::revoke(pool, id: i64, actor: &str) -> Result<bool>` (audit `curation.waiver.revoke`).
  - `waivers::list(pool, repo_id: Option<i64>, include_inactive: bool) -> Result<Vec<Waiver>>`.
  - `waivers::active_for(pool, repo_id: i64, crate_name_lower: &str, now: DateTime<Utc>) -> Result<Vec<Waiver>>`.
  - `Waiver::covers(&self, rule: RuleId, v: &semver::Version) -> bool`: `rule` NULL covers all rules; `version_req` NULL covers all versions.
- Waivers always store the owning remote repo's id (decision 9); the admin API in Task 9 resolves virtual names.

- [ ] **Step 1: Write failing tests:** `covers_matches_rule_and_version_req`, `null_rule_covers_every_rule`, `expired_waiver_not_returned_by_active_for`, `revoked_waiver_not_returned_by_active_for`, `create_rejects_blank_reason`, `create_writes_audit_row`.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(curation): waivers`.

---

### Task 7: Engine

**Files:**
- Create: `crates/server/src/curation/engine.rs`
- Test: `crates/server/tests/curation.rs`

**Interfaces:**
- Consumes: Tasks 1, 2, 5, 6.
- Produces:
  - `engine::evaluate_crate(state: &AppState, repo: &RepoRow, name_lower: &str) -> Result<Vec<(String, Verdict)>>`: one `(version string, Verdict)` per cached version. Loads, once per call: the rule configs, the crate's `crate_versions` rows (effective yank state, `published_at`, `first_seen_at`), advisories whose `normalized_name` matches, and active waivers. Evaluates with `rules::evaluate_rules`, moves `Mode::DryRun` hits to `Verdict::dry_run`, moves waived reasons to `Verdict::waived`. Returns an empty list for a crate with no rows.
  - `engine::evaluate(state, repo, name_lower, version: &str) -> Result<Option<Verdict>>`: `None` when the version is unknown. Calls `evaluate_crate` and picks the version.
  - `engine::record_changes(state, repo, name_lower, &[(String, Verdict)]) -> Result<()>`: upserts `policy_decisions` (latest per `(version_id, rule)`) and writes an `audit_log` row `curation.block` / `curation.unblock` only when a version's blocked state differs from the stored decision.
- Both `evaluate*` functions take the clock from a `fn now() -> DateTime<Utc>` seam on `AppState` (`pub clock: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>`, default `Utc::now`) so tests can fix time.
- Policy lookups are global per rule and per owning remote repo for waivers (decision 9).

- [ ] **Step 1: Write failing tests** (`#[sqlx::test]`, insert crate and version rows via SQL helpers in `tests/common`):
  - `evaluate_blocks_version_with_vulnerability_advisory`.
  - `evaluate_applies_waiver_and_lists_it_under_waived`.
  - `dry_run_rule_reports_hit_but_does_not_block`.
  - `evaluate_crate_loads_all_versions_in_one_pass` (assert verdict count equals version count).
  - `record_changes_writes_one_audit_row_per_transition` (call twice with the same verdict: still one row; then add a waiver: a second `curation.unblock` row).
  - `unknown_version_returns_none`.
  - `database_error_is_returned_not_swallowed` (drop the `advisories` table inside the test and assert `Err`).
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(curation): policy engine`.

---

### Task 8: Enforcement on download and index

**Files:**
- Modify: `repos/mod.rs` (add `Download::Blocked(Verdict)` variant), `repos/remote.rs` (rename the existing `index` to `index_unfiltered`; new `pub async fn index` wraps it and applies the engine; `download` checks the engine first; `download_locked` calls `index_unfiltered`), `repos/virtual_.rs` (pass `Blocked` through; the existing `match` arms already delegate), `cargo_api/download.rs` (map `Download::Blocked`), `error.rs` (new `AppError::PolicyBlocked { detail: String, rules: Vec<&'static str> }`: status 403, detail text, header `X-Curator-Policy`), `curation/mod.rs`.
- Test: `crates/server/tests/curation.rs` using wiremock upstream and the `testing` harness (`spawn`, `get_index`)

**Interfaces:**
- Consumes: `engine::evaluate_crate`, `engine::evaluate`, `engine::record_changes`.
- Produces: no new public API beyond `Download::Blocked(Verdict)` and `AppError::PolicyBlocked`.
- Behaviors:
  - `remote::index`: for `Found { lines, stale }`, call `evaluate_crate`; for each version with `Verdict::is_blocked()`, set `"yanked": true` on its line via `curator_core::index::set_yanked`; dry-run hits change nothing. Then `record_changes`. Cold case: `index` already fetches upstream; if that returns `Unavailable`, the answer is unchanged (503 via existing path).
  - `remote::download`: before serving a stored blob or fetching upstream, call `evaluate`. When blocked, return `Download::Blocked`. If the version row is not yet known, call `index_unfiltered` first (existing cold path), then evaluate. Applies even when the blob is cached.
  - A virtual repo whose owner is a local member is unaffected (local code path has no engine call).
  - `cargo_api/download.rs` maps `Blocked(verdict)` to `AppError::PolicyBlocked` with `detail = verdict.detail(name, version)`.
  - ETags need no change: the index ETag is the SHA-256 of the body, so a changed yank state changes it (this replaces the policy-epoch idea in decision 14).

- [ ] **Step 1: Write failing tests:**
  - `blocked_download_returns_403_with_reason_and_header`: advisory RUSTSEC fixture inserted for `serde 1.0.0`; GET download gives 403, body contains `blocked: vulnerable (RUSTSEC-…)`, header `x-curator-policy: vulnerable`.
  - `blocked_version_is_yanked_in_index_but_still_listed`.
  - `cached_blob_is_still_blocked`.
  - `all_versions_blocked_crate_still_has_index_with_all_yanked`.
  - `waiver_unblocks_download_and_index`.
  - `dry_run_rule_changes_nothing_on_the_wire`.
  - `immature_version_blocked_then_allowed_after_clock_moves_past_two_days` (use the clock seam).
  - `virtual_repo_enforces_through_remote_owner` and `virtual_repo_with_local_owner_is_not_gated`.
  - `index_etag_changes_when_a_waiver_is_added`.
  - `cold_download_with_failed_upstream_index_returns_503`.
- [ ] **Step 2: Run** `cargo test -p curator-server --test curation` — FAIL.
- [ ] **Step 3: Implement** as described. Keep `remote::index`'s public signature unchanged.
- [ ] **Step 4: Run** the full server test suite — PASS (existing remote/virtual tests must still pass; adjust only where a default-on rule such as `single_version` or `immature` now fires: set the clock or insert dates in those fixtures, or disable the rules in the shared test harness config and enable them in `curation.rs`).
- [ ] **Step 5: Commit** `feat(curation): enforce policies on download and index`.

---

### Task 9: Admin API for curation

**Files:**
- Create: `crates/server/src/admin/curation.rs`
- Modify: `admin/mod.rs` (register routes), `admin/openapi.rs`, `crates/core/src/api.rs` (response types with `ToSchema`, following existing types there)
- Test: `crates/server/tests/admin_api.rs` (follow its `send`/`get` helpers)

**Interfaces:**
- Consumes: Tasks 1–7.
- Produces routes (all under `/api/v1/admin/curation`, annotated with `#[utoipa::path]` like the existing handlers):
  - `GET /rules` (reader) and `PUT /rules/{rule}` (admin; body `{enabled, mode, params}`; validates params; audit `curation.rule.update`).
  - `GET /waivers?repo=&include_inactive=`, `POST /waivers` (body `{repo, crate, version_req?, rule?, reason, expires_at?}`; `repo` may be a virtual repo name, resolved with `virtual_::explain`/owner lookup to the owning remote member, else 400 `waivers apply to remote repositories`), `DELETE /waivers/{id}`.
  - `GET /evaluate?repo=&crate=&version=` (reader): full `Verdict` with blocked, dry-run and waived reasons.
  - `GET /blocked?repo=&page=&per_page=` (reader): versions with an enforced block, using `window`.
  - `GET /advisories?crate=&page=&per_page=`, `GET /advisories/status`, `POST /advisories/sync` (admin; runs `sync::sync_once`, returns the outcome).
- Core API types: `RuleView`, `WaiverView`, `VerdictView`, `ReasonView`, `AdvisoryView`, `SyncStatusView`, `BlockedVersionView`.

- [ ] **Step 1: Write failing tests:** `rules_list_returns_five_defaults`, `rule_update_requires_admin_scope`, `rule_update_validates_params` (negative `min_age_days` is 400), `waiver_create_via_virtual_repo_resolves_owner`, `waiver_create_rejects_local_repo`, `evaluate_endpoint_shows_waived_reasons`, `blocked_lists_enforced_blocks_only`, `advisory_sync_endpoint_runs_sync`.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS. Then regenerate the web API types with `just gen-api` against a running server and commit `web/app/types/api.d.ts`.
- [ ] **Step 5: Commit** `feat(curation): admin API`.

---

### Task 10: Dependency graph

**Files:**
- Create: `crates/server/src/curation/graph.rs`
- Modify: `repos/remote.rs` (`upsert_version` call site writes edges), `repos/local.rs` (publish writes edges), `main.rs` (backfill task), `admin/curation.rs` (routes)
- Test: `crates/server/tests/curation.rs`, `admin_api.rs`

**Interfaces:**
- Produces:
  - `graph::write_edges(tx: &mut Transaction<'_, Postgres>, version_id: i64, index_line: &serde_json::Value) -> Result<()>`: replaces the version's `version_deps` rows from the line's `deps` array (`name`, `req`, `kind` default `normal`, `optional`, `target`, `registry`, `package` as `rename`), `dep_name_lower` from the real package name (`package` if present, else `name`), lowercased.
  - `graph::backfill(pool: &PgPool) -> Result<u64>`: idempotent; fills edges for versions that have none, in batches of 500; called once at startup after migrations.
  - `graph::dependents(pool, repo_id, crate_lower: &str, version: Option<&str>, depth: u8) -> Result<Vec<DependentNode>>` and `graph::dependencies(pool, repo_id, crate_lower, version: &str, depth: u8) -> Result<Vec<DependencyNode>>` and `graph::impact(pool, advisory_id: &str) -> Result<Vec<ImpactNode>>`. `depth` is clamped to 1..=10. Resolution of a requirement picks the highest cached non-yanked version satisfying `req` (flag `approximate: true` on every node). Cycles are cut: a node is expanded once per query.
  - Routes: `GET /api/v1/admin/repos/{r}/crates/{c}/versions/{v}/dependents?depth=`, `.../dependencies?depth=`, and `GET /api/v1/admin/curation/advisories/{id}/impact`.

- [ ] **Step 1: Write failing tests:**
  - `write_edges_stores_deps_with_kind_and_rename`.
  - `publish_and_remote_cache_both_write_edges`.
  - `backfill_fills_missing_edges_and_is_idempotent`.
  - `dependencies_resolves_highest_matching_cached_version`.
  - `dependents_finds_reverse_edges_across_versions`.
  - `dependencies_handles_cycles` (a depends on b, b depends on a).
  - `depth_is_capped_at_ten`.
  - `impact_lists_affected_versions_and_their_dependents`.
- [ ] **Step 2: Run** — FAIL.
- [ ] **Step 3: Implement** with recursive CTEs where the cycle guard is an array of visited version ids.
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(curation): dependency graph`.

---

### Task 11: CLI

**Files:**
- Create: `crates/cli/src/cmd/curation.rs`
- Modify: `crates/cli/src/cmd/mod.rs`, `crates/client/src/lib.rs` (client methods for the new routes, following the existing ones), `crates/cli/tests/cli.rs`, `crates/mcp/src/lib.rs` (only if existing admin routes are exposed as tools; add read-only `curation_evaluate` and `curation_blocked` if so)
- Test: `crates/cli/tests/cli.rs`, `crates/client/tests/client.rs`

**Interfaces:**
- Consumes: Task 9 and 10 routes.
- Produces subcommands: `curator curation rules`, `curation rule set <rule> [--enabled true|false] [--mode enforce|dry-run] [--param key=value]…`, `curation waiver list|add|remove`, `curation evaluate <repo> <crate> <version>`, `curation blocked [--repo]`, `curation advisories sync|status`, `curator crate dependents|dependencies <repo> <crate> <version> [--depth N]`. Output uses `output.rs` tables and honors the existing `--json` convention.

- [ ] **Step 1: Write failing tests** against the existing CLI test harness: `rules_command_prints_five_rules`, `waiver_add_then_list_shows_it`, `evaluate_prints_reason_for_blocked_version`, `dependents_prints_tree`.
- [ ] **Step 2: Run** `cargo test -p curator-cli` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** — PASS.
- [ ] **Step 5: Commit** `feat(cli): curation commands`.

---

### Task 12: Web UI

**Files:**
- Create: `web/app/pages/curation.vue`, `web/app/components/PolicyBadge.vue`, tests in `web/tests/` following existing ones
- Modify: the version table page under `web/app/pages/crates/[repo]/` (show `PolicyBadge`; the version detail from `GET /admin/repos/.../crates/{c}` needs a `policy` field: add `blocked_reasons: ReasonView[]` to the existing version detail response in `admin/crates.rs` using `engine::evaluate_crate`), the layout navigation
- Test: `web/tests` (vitest) and `web/e2e` smoke (add a Curation page load)

**Interfaces:**
- Consumes: Task 9 routes and generated types in `web/app/types/api.d.ts`.
- The Curation page has four sections: Rules (toggle, mode, parameters), Waivers (list, revoke, create), Blocked versions (with "Create waiver" per reason), and Advisory sync status with a "Sync now" button. Use only the design tokens and components already in `web/app` (`DESIGN.md`, no hard-coded hex colors, per the recent design-drift fixes). The badge shows `blocked`, `dry run` or `waived` and lists reasons on hover or focus.

- [ ] **Step 1: Write failing tests:** `PolicyBadge renders blocked state with reasons`, `PolicyBadge renders dry-run and waived states`, `curation page lists rules and saves a changed parameter` (mock `useApi`).
- [ ] **Step 2: Run** `just web-test` — FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `just web-test` and `just web-e2e` — PASS.
- [ ] **Step 5: Commit** `feat(web): curation page and policy badge`.

---

### Task 13: Documentation and end-to-end check

**Files:**
- Modify: `README.md` (new "Curation policies" section: the five rules and defaults, dry-run, waivers, advisory sync settings `advisory_sync_interval_secs` and `advisory_db_url`, `crates_io_api_url`, `publish_date_timeout_secs`; what a blocked build looks like), `curator.example.toml`, `docs/superpowers/specs/2026-12-16-curation-policies-design.md` (replace decision 14 text with the ETag finding from Task 8)
- Test: `scripts/e2e.sh` (extend)

- [ ] **Step 1:** Extend `scripts/e2e.sh`: after the existing flow, insert a fixture advisory through the sync mock or SQL, request the download of an affected version, and assert HTTP 403 and the reason text.
- [ ] **Step 2: Run** `just e2e` — expect FAIL before the docs and script are updated, PASS after.
- [ ] **Step 3:** Write the docs.
- [ ] **Step 4: Run** `cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace` and `just e2e` — all PASS.
- [ ] **Step 5: Commit** `docs: curation policies`.

---

## Self-review notes

- Spec coverage: RustSec sync (3), vulnerable/unmaintained/stale/single_version/immature (5), CVE relaxation (5), waivers (6, 9), dry-run (5, 7, 8), 403 and index yank (8), publish dates and first-seen fallback (4, 5), graph and queries (10), admin API, CLI, UI (9, 11, 12), audit on change (7), docs (13). The vet hook (empty exemption-provider list) is not built in this plan on purpose: it belongs to project 3, and `engine::evaluate_crate` is the single place to add it.
- Resolved here: publish dates live in `crate_versions.published_at`; the ETag needs no epoch because it hashes the body.
