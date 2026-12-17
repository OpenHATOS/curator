# Curator: curation policies, RustSec sync and dependency graph

Date: 2026-12-16
Status: draft for approval

Scope: this document covers projects 1 and 2 of three. Project 3 (cargo-vet
import and its optional policies) gets its own design later. Section
"Hook for cargo-vet" lists what project 1 must leave ready for it.

## Intent

Curator is the single checkpoint every dependency of the owner's Rust work
passes through (see the 2026-12-15 registry design, which left blocking out
of scope but asked the data model to make it a natural addition). This
change adds that blocking. Curator refuses to serve a version that a policy
says is unsafe, in the way JFrog Artifactory's Curation product does. The
failure must be loud: the build fails with a 403 that says why. The owner
then edits `Cargo.toml` or `Cargo.lock` to use another version or crate.

## Goals

1. Sync the RustSec Advisory Database into Postgres on a schedule and on
   demand.
2. A policy engine that decides, per crate version, `allow` or `block` with
   one or more reasons. It runs on every `.crate` download and on every
   index response (see "Enforcement").
3. Built-in rules, all **on by default** except where noted:
   - `vulnerable`: a RustSec advisory of kind vulnerability affects the
     version (no patched/unaffected range covers it).
   - `immature`: the version was published fewer than N days ago.
     Default N = 2.
   - `unmaintained`: a RustSec `unmaintained` advisory affects the crate.
   - `stale`: the version is the crate's latest and was published more than
     N months ago. Default N = 18. Older versions of a crate that has a
     newer release are never `stale`.
   - `single_version`: the crate has exactly one published version.
4. CVE relaxation: an `immature` block is lifted when the version is the first
   cached release that fixes a RustSec advisory that affects another version
   of the same crate that curator has cached. Optionally restricted to a
   minimum CVSS score (default: any score).
5. Waivers: an admin can exempt one crate version (or a whole crate, or a
   version requirement such as `^1.2`) in one repository from one rule or
   from all rules, with a reason and an optional expiry.
6. Dry-run mode per rule: the decision is computed, logged and shown in the
   UI, but not enforced.
7. A dependency graph in the database: for every cached version, its
   resolved-by-name dependency edges, with queries for "what depends on X
   version V" (reverse) and "what does V pull in" (forward, transitive).
8. Admin API, CLI and web UI surfaces to list rules and their settings,
   change them, manage waivers, see blocked versions and the reason, trigger
   a RustSec sync, and run graph queries.
9. Every policy decision that blocks, every waiver change and every rule
   change goes to the existing `audit_log`.

## Non-goals

- cargo-vet import and the vet policies (project 3).
- License policies, malware scanning, source scanning.
- Policies on local (private) repositories. The owner's own crates are not
  gated. Rules apply to **remote** repos only; a virtual repo applies the
  rule set of the member that owns the crate name.
- A general rules language (CEL, Rego). Rules are Rust code.
- Cross-registry resolution of dependencies that name another registry:
  graph edges to crates in other registries are stored but not followed.
- A UI for visualizing the graph beyond a list/tree view.

## Anti-goals

- **Silent failure.** A block with no reason, or a policy that is skipped
  because a data source was down and nobody could tell.
- **Surprise lockouts at the data layer.** Missing facts must not turn into
  blocks by accident. See "Failure behavior".
- **A yank that Cargo ignores.** Cargo still downloads yanked versions
  pinned in a lockfile, so marking a version yanked is not enough.

## Constraints from the existing code

- `crate_versions` already has `upstream_yanked` and `yank_override`;
  `COALESCE(yank_override, upstream_yanked)` is the effective yank state in
  index serving (`repos/local.rs`, `admin/crates.rs`, `cargo_api/search.rs`).
  `yank_override` stays a manual admin lever and wins over policy.
- Download dispatches by repo kind in `cargo_api/download.rs` and returns a
  `Download` enum; virtual repos delegate to members in `repos/virtual_.rs`.
  Index answers are `IndexAnswer` with raw JSON index lines, which include
  `deps` (the graph can be built from data already cached).
- The sparse index has no publish date and `published_at` is NULL for remote
  versions. See "Publish dates".
- Runtime settings are one JSON blob under `settings.global`; migrations are
  numbered SQL files in `crates/server/migrations`.
- The 403/`AppError` mapping lives in `error.rs`. A new variant carries the
  reasons.

## Approaches considered

- **A. Rules as typed Rust code, evaluated per request (chosen).** Each rule
  is a pure function over pre-loaded facts. The DB holds rule settings,
  waivers and facts. Always current; the age gate needs no timers. Costs a
  few indexed queries per download, which curator's scale allows.
- **B. Precomputed verdict table.** Fast lookups, but verdicts go stale
  (age expiry needs a `blocked_until`), and a background job becomes a
  correctness dependency.
- **C. Expression language (CEL/Rego).** Flexible but heavy for a handful of
  built-in rules; later rules such as cargo-vet are better as code.

The owner chose A.

## Design

### Data model (new migration `0005_curation.sql`)

- `advisories(id text pk, crate_name_lower, kind, aliases text[], title,
  description, date, withdrawn, cvss text NULL, cvss_score numeric NULL,
  patched text[], unaffected text[], affected_versions jsonb NULL,
  url, raw jsonb)`: `kind` is `vulnerability`, `unmaintained`, `unsound`
  or `notice` (RustSec "informational" values). Indexed by
  `crate_name_lower`.
- `advisory_sync_state(id=1, commit text, synced_at, status, error)`.
- `version_publish_dates`: `version_id pk -> crate_versions`, `published_at`,
  `source`. (Alternative: fill `crate_versions.published_at`; the builder
  chooses, see "Left to the builder".)
- `policy_rules(rule text pk, enabled bool, mode text check in
  ('enforce','dry_run'), params jsonb)`: seeded with the defaults above.
- `policy_waivers(id, repo_id, crate_name_lower, version_req text NULL,
  rule text NULL, reason, created_by, created_at, expires_at NULL,
  revoked_at NULL)`: `rule` NULL means all rules.
- `version_deps(version_id -> crate_versions, dep_name_lower, req text,
  kind text, optional bool, target text NULL, registry text NULL,
  rename text NULL)`: written whenever an index line is stored. Indexed on
  `dep_name_lower` for reverse queries.
- `policy_decisions` (dry-run and blocked-event log for the UI):
  `version_id, rule, outcome, mode, at`, keeping the latest per
  `(version_id, rule)` only.

### Rule engine

`curation` module with one entry point:
`evaluate(state, repo, crate, version) -> Verdict` where `Verdict` is
`Allow` or `Block(Vec<Reason>)` plus a separate `Vec<DryRunHit>`. A `Reason`
has the rule name, a one-line message and optional detail (advisory id and
URL, age, threshold). Facts are loaded once per call (advisories for the
crate, publish dates, version list, waivers, rule settings), then each rule
is a pure function over them, which makes rules unit-testable without a
database.

Rule semantics:

- `vulnerable`: advisories of kind `vulnerability` (and `unsound` when the
  rule param `include_unsound` is true; default false), not withdrawn,
  whose version ranges match. Matching follows the RustSec definition: a
  version is affected unless it matches a `patched` or `unaffected`
  requirement. Prerelease and build metadata handling follows the RustSec
  `rustsec` crate behavior.
- `unmaintained`: any non-withdrawn `unmaintained` advisory for the crate
  affects the version (RustSec scopes these by version too).
- `stale`: only for the crate's highest non-yanked version, only when its
  publish date is known.
- `single_version`: the remote index lists exactly one version, counting
  yanked ones.
- `immature`: publish date within N days. When the publish date is unknown,
  the rule does not block (see "Failure behavior").
- CVE relaxation applies only to `immature`. It applies when the version is
  in the `patched` set of an advisory that counts as a vulnerability (kind
  `vulnerability`, or `unsound` when the `vulnerable` rule's
  `include_unsound` is on and enabled), whose affected versions include at
  least one other cached version of the same crate, and when no older cached
  version already satisfies that advisory's `patched` requirement. So the
  first cached fixing release is relaxed, and a later one is not.
  `unmaintained` and `notice` advisories never relax.
- Waivers are checked last and remove matching reasons, recorded in the
  decision log. Expired and revoked waivers are ignored.
- Rule precedence: rules never override each other except by waiver and
  CVE relaxation. A version blocked by any enforcing rule is blocked.

### Enforcement

- **Download** (`cargo_api/download.rs`, via a wrapper around remote
  download so virtual repos get it too): evaluate before opening the blob
  and before any upstream fetch. A block returns **403** with a JSON body and
  a short plain-text message that names every reason, e.g.
  `curator: serde_yaml 0.9.34 blocked: unmaintained (RUSTSEC-2024-0320)`.
  An `X-Curator-Policy` response header carries the rule names.
- **Index** (`repos/remote.rs` index answer): versions that a policy blocks
  are returned with `"yanked": true`, so new resolution avoids them and
  `cargo update` falls back to another version. Versions are never removed
  from the index (that would break lockfile consistency). Dry-run hits do not
  change the index.
- **A crate blocked for every version** still resolves in the index with all
  versions yanked; Cargo reports no matching version, and the download of a
  pinned version gives the 403 message.
- `yank_override` explicitly set to `false` means "unyank" for the index but
  does not bypass policy on download; to bypass policy use a waiver.

### RustSec sync

- Source: the `rustsec/advisory-db` GitHub repository, fetched as a tarball
  of `main` (no git dependency), parsing `crates/*/RUSTSEC-*.md` TOML front
  matter. The ETag/commit SHA is stored so unchanged syncs are cheap.
- Runs at startup if never synced (a failed first sync counts as never
  synced), then every 6 hours (configurable, with
  `advisory_sync_interval_secs` in the config). After a failed run it retries
  after the shorter of the interval and 10 minutes. Also runs on
  `POST /api/v1/admin/curation/advisories/sync`. Syncs are serialised: a call
  that arrives during a sync waits for it, then runs its own.
- Size caps: a download over 64 MiB fails the sync and keeps the stored rows.
  An advisory file over 1 MiB is skipped with a warning.
- Upserts advisories and removes ones that vanish. The advisory DB is public
  data; the fetch uses a generic client name.
- Sync failure never disables enforcement; the last good data stays.

### Publish dates

Use the crates.io API `GET /api/v1/crates/{name}` (one request returns
`created_at` for every version) when an index is refreshed and the crate has
versions without a date. Requests carry an identifying User-Agent as the
crates.io crawler policy requires, are rate-limited and are single-flighted
per crate. Non-crates.io upstreams that lack the API leave dates unknown.

### Failure behavior

- Unknown publish date: `immature` uses curator's first-seen time as the
  date (see decision 18); `stale` does not block. The verdict records that
  the date was a fallback so the UI can show it.
- RustSec never synced: `vulnerable` and `unmaintained` cannot fire; the UI
  and `/healthz`-style status show a "no advisory data" warning.
- Database failure during evaluation: the request fails with 500, never
  allow-by-default.
- Cached `.crate` blobs are subject to policy like fresh ones: a policy
  block applies even when the blob is on disk.

### Dependency graph

- `version_deps` rows are written in the same transaction that stores a
  version's index line (remote cache fill and local publish), and
  backfilled by a one-time migration job from stored `index_line` JSON.
- Edges are by crate **name** and version requirement, as Cargo's index
  records them. Resolution of "which version" uses the cached version list
  and Cargo's semver rules: for graph queries we compute the highest cached
  matching non-yanked version, and report that the result is approximate
  (it is not a lockfile resolution).
- Queries (admin API + CLI + UI):
  - `dependents(crate, version?)`: reverse edges, one level or transitive
    with a depth limit.
  - `dependencies(crate, version, depth)`: forward tree.
  - `impact(advisory_id)`: all cached versions affected by an advisory and
    their dependents.
- Recursive CTEs with a depth cap (default 10) and cycle protection.

### Admin API, CLI, UI

- `GET/PUT /api/v1/admin/curation/rules` (list, update enable/mode/params).
- `GET/POST/DELETE /api/v1/admin/curation/waivers`.
- `GET /api/v1/admin/curation/evaluate?repo=&crate=&version=` returns the
  full verdict including dry-run hits and waived reasons.
- `GET /api/v1/admin/curation/blocked` lists blocked and dry-run versions.
- `GET /api/v1/admin/curation/advisories`, `POST .../advisories/sync`.
- `GET /api/v1/admin/repos/{r}/crates/{c}/versions/{v}/dependents|dependencies`.
- CLI subcommands mirror these. The version table in the web UI shows a
  policy badge using the existing design tokens, and the UI gets a
  Curation page (rules, waivers, blocked list, sync status).
- Waiver-create is the only way to let a blocked version through, so the UI
  offers "Create waiver" next to each reason.

### Hook for cargo-vet (project 3)

The evaluator takes a list of "exemption providers" consulted after rules
run, before waivers. In project 1 the list is empty. The owner's decision for
project 3: a version that appears in an imported, vetted audit list is
**exempt** from `immature`, `stale`, `single_version` and `unmaintained`,
but not from `vulnerable` (only a waiver lifts that). That scoping is the
assistant's proposal, to be confirmed when project 3 is designed. Optional
vet policies (block versions that are not vetted) will be new rules with
default `enabled = false`.

## Left to the builder

- Whether publish dates live in `crate_versions.published_at` or a new table.
- Exact crate to parse advisory TOML (the `rustsec` crate vs. own parsing).
- JSON shape of the 403 body, as long as it names rule and reasons.
- Background-job mechanism (tokio interval in the server process is fine).
- Test strategy; rule functions should be unit tested, API paths in
  `tests/admin_api.rs` style.

## Calls made by the assistant (not yet confirmed by the owner)

1. Policies apply to remote repos only, not local.
2. Blocked versions are marked yanked in the index and refused with 403 on
   download; they are not removed from the index.
3. (Superseded by decision 18.)
4. `single_version` is on by default as asked; it will block brand-new
   crates and any crate that has only one release until waived. Dry-run mode
   is available per rule.
5. `unsound` advisories do not block by default.
6. Vet-listed versions are exempt from all rules except `vulnerable`.
7. CVE relaxation compares against cached versions of the crate (curator
   does not know consumers' lockfiles).
8. Advisory source is the GitHub tarball, refreshed every 6 hours.

## Resolved during builder review (assistant's calls)

9. **Scope of rules and waivers.** Rule settings (`policy_rules`) are global.
   Waivers are stored against the remote repo that owns the crate. Creating a
   waiver through a virtual repo name resolves to the owning member; a waiver
   on a virtual repo name never matches by itself.
10. **Cold evaluation.** `single_version` and `stale` need the version list.
    If no index is cached, evaluation fetches it first (cargo normally reads
    the index before downloading, so this is the rare case). If that fetch
    fails, the download returns 503 with the reason, not allow and not 500.
11. **"Cached" means a `crate_versions` row** (known from the index), not a
    `.crate` blob on disk. CVE relaxation uses index rows.
12. **`stale`** looks at the highest *stable* (non-prerelease) version whose
    effective yank state, `COALESCE(yank_override, upstream_yanked)`, is not
    yanked. Policy yanks are not counted (that would be circular).
13. **Batch evaluation.** The engine has a batch entry point
    `evaluate_crate(state, repo, crate) -> Vec<(version, Verdict)>` that loads
    facts once per crate; index serving uses it. Single-version evaluation
    for downloads calls the same code.
14. **Index rewriting is serve-time only, and the ETag needs no change.** Stored
    `index_line` is unchanged. The index ETag is the SHA-256 of the response
    body (`cargo_api/index.rs`), so a changed yank state changes the ETag. This
    replaces the policy-epoch idea. Test `index_etag_changes_when_a_waiver_is_added`
    covers it. The advisory sync's own ETag (the tarball's, in
    `advisory_sync_state.commit`) is separate and is only used for `If-None-Match`.
    Clients see the new yank state at their next `cargo update`.
15. **`version_deps` backfill** is an idempotent startup task that runs
    after migrations, not part of the SQL migration.
16. **Audit volume.** `audit_log` gets one row when a version's verdict
    changes (allow to block, block to allow, waived), not one per request.
    Per-request counts are not recorded.
17. **Auth.** All new admin endpoints use the existing admin-only mechanism.

## Owner decisions after review

18. **Unknown publish date (owner chose option b).** Curator first tries the
    crates.io lookup during the request with a short timeout (default 3 s,
    configurable). If it still has no date, it uses the crate version's
    first-seen time in curator (`crate_versions` row creation time) as the
    publish date for `immature`. This blocks for at most N days after first
    sight, so a lookup failure cannot let a fresh release through. `stale`
    does not use the first-seen fallback: with an unknown date it does not
    block, since first-seen would only make a version look newer. The UI
    marks decisions that used the fallback.
