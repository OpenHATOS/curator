# Curator Plan 4: GitHub Sign-in Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sign in to curator with a GitHub App. Access is decided by the
user's role in one configured org: owner → admin, member → read, anyone else
→ refused. The role is re-checked periodically, and API tokens are capped to
their creator's current access.

**Architecture:**
- A new `github` module in curator-server wraps GitHub's OAuth and REST
  endpoints. Its base URLs are configurable, so wiremock stands in for GitHub
  in tests.
- Users, sessions and login attempts live in Postgres (migration 0002).
- `Principal` gains the user's id and role. One `access` module decides
  effective scopes, re-checks roles in the background, and applies the outage
  rule: read never expires, elevated access expires after the grace period.
- The web UI gains a GitHub button and hides admin-only controls from members.
- The CLI gains `login --token`.

**Tech Stack:**
- Existing: Rust 1.100, edition 2024, axum, sqlx, Postgres 17, wiremock,
  Nuxt 4, Nuxt UI, Vitest, Playwright.
- New crates: `aes-gcm`, `hkdf`, `sha2` (already used), `base64`, `rand`
  (already used).

**Spec:** `docs/superpowers/specs/2026-12-15-curator-github-auth-design.md`.
It extends `docs/superpowers/specs/2026-12-15-curator-cargo-registry-design.md`.

## Global Constraints

- Everything in Plans 1–3's Global Constraints still applies. Notably:
  - no `unsafe`
  - `cargo fmt`, and clippy with `-D warnings`
  - sqlx runtime queries only
  - errors as `{"errors":[{"detail"}]}`
  - the dev DB on localhost:54330 with `RUST_TEST_THREADS=4`
- **Tests never call real GitHub.** `github.web_url` and `github.api_url`
  point at wiremock. The `testing` harness provides that mock.
- **Org roles map exactly:**
  - `state: active` with `role: admin` → owner: read, publish, admin
  - `state: active` with `role: member` → member: read
  - anything else → none
  - The password admin is an owner.
- **The outage rule (owner decision).**
  - While GitHub is unreachable, read access never expires.
  - Publish and admin expire `outage_grace_secs` (default 86400) after the
    last successful check.
  - "Unreachable" means a network error, a 5 s timeout, a 5xx, or a
    429/403 response with rate-limit headers.
- **"Lost access":**
  - Triggers:
    - membership 404
    - pending membership
    - any role other than admin or member
    - 403 carrying an `X-GitHub-SSO` header
    - 403 without rate-limit headers
    - any `error` in a token-endpoint body, even with HTTP 200, except
      `incorrect_client_credentials`, which is treated as unreachable and
      logged at error level
  - Effects:
    - role becomes `none`
    - the user's sessions are deleted
    - the audit entry `auth.role_lost` is written
  - A decryption failure is audited as `auth.reauth_required` and has the
    same effects.
- **Refresh tokens are single-use.**
  - The refresh runs under `SELECT … FOR UPDATE` on the user row, and the new
    token pair is stored in the same transaction.
  - It runs only when the access token is expired or within 300 s of
    expiry.
  - Curator runs as one process, and the in-memory single-flight relies on
    that.
- **Re-check timing.** Re-check only requests that carry a credential.
  - When the role is stale but usable, serve on the last known role and
    re-check in the background.
  - Block, with a 5 s timeout, only when the stored role is no longer
    usable for the requested scope.
  - Defaults: `role_check_interval_secs` = 3600; retry backoff after an
    unreachable answer = 60 s.
- **Redirect URI.** It is
  `<effective public_url>/api/v1/auth/github/callback`, built from the
  config `public_url` or the admin setting. It is never built from the Host
  header. Without a public URL, `/start` answers 409 with the detail
  `set public_url before using GitHub sign-in`.
- **GitHub tokens at rest** are encrypted with AES-256-GCM.
  - The key is HKDF-SHA256 of `client_secret`, with info
    `curator/github-token`.
  - The stored form is `base64(nonce ‖ ciphertext)`.
- **Startup.** The server refuses to start when neither GitHub sign-in
  (client_id, client_secret and org all set) nor `admin_password` is
  configured. This replaces today's generated-password fallback. The admin
  row is only bootstrapped when `admin_password` is set.
- **Audit actors:** `github:<login>`, `admin`, `token:<name>`.

## Review Focus

1. **A demoted or removed owner keeps power.** After GitHub reports
   member, or 404, at the next check, admin routes answer 403 for both
   sessions and tokens. Lost access deletes the sessions. Tests are in
   Task 4: `demotion_drops_admin`, `removal_deletes_sessions_and_blocks_tokens`.
2. **A GitHub outage stops CI reads.** A read token whose creator cannot be
   checked for longer than the grace period still reads. Its publish and
   admin scopes are refused. Test in Task 4:
   `outage_past_grace_keeps_read_drops_publish`.
3. **Refresh-token rotation locks a user out.** Concurrent requests for a
   stale user cause exactly one refresh call, and the new refresh token is
   the one used next time. Test in Task 4: `refresh_is_single_flight_and_rotates`.
4. **The session cookie is lost after the cross-site callback.** The
   callback answers 200 with a same-origin HTML page using meta refresh, not
   a 302. A real-browser test proves the cookie arrives. Tests: Task 3,
   `callback_returns_page_not_redirect`; Task 8, the Playwright sign-in.
5. **A member escalates through tokens.** A member cannot create a publish
   or admin token. An owner's publish token becomes read-only when the owner
   is demoted. Tests in Task 5: `member_cannot_create_publish_token`,
   `token_capped_by_creator_role`.

---

### Task 1: GitHub client, config and token crypto

**Files:**
- Modify `crates/server/src/config.rs`. Add `pub github: Option<GithubConfig>`:
  - fields `client_id`, `client_secret`, `org`, `role_check_interval_secs`
    (default 3600), `outage_grace_secs` (default 86400), `web_url` (default
    `https://github.com`), `api_url` (default `https://api.github.com`)
  - env names `CURATOR_GITHUB_*` through the existing figment layering
  - a redacting Debug for `client_secret`
  - `Config::validate()` fails when neither login method is configured
- Create `crates/server/src/github/mod.rs`, `github/client.rs` and
  `github/crypto.rs`.
- Modify `crates/server/src/bootstrap.rs`. Create the admin row only when
  `admin_password` is set, and remove the generated password.
- Modify `crates/server/src/main.rs` to call `validate()`.
- Tests: unit tests in `github/client.rs` (wiremock) and `github/crypto.rs`.
  Extend `tests/config.rs` and `tests/bootstrap.rs`.

**Interfaces:**
- Produces:
  - `github::Client::new(cfg: &GithubConfig, http: reqwest::Client) -> Client`,
    with a 5 s timeout on every call.
  - `Client::authorize_url(&self, redirect_uri: &str, state: &str, code_challenge: &str) -> String`
  - `async fn exchange_code(&self, code: &str, redirect_uri: &str, verifier: &str) -> Answer<TokenPair>`
  - `async fn refresh(&self, refresh_token: &str) -> Answer<TokenPair>`
  - `async fn user(&self, access_token: &str) -> Answer<GithubUser { id: i64, login: String }>`
  - `async fn membership(&self, access_token: &str) -> Answer<OrgRole>`.
    This calls `GET /user/memberships/orgs/{org}`.
  - `enum Answer<T> { Ok(T), Lost(String /*reason*/), Unreachable(String) }`.
    Classification follows the Global Constraints exactly.
  - `enum OrgRole { Owner, Member }`.
  - `TokenPair { access_token, access_expires_at: DateTime<Utc>, refresh_token, refresh_expires_at }`.
  - `github::crypto::Sealer::new(client_secret: &str) -> Sealer`, with
    `seal(&self, plain: &str) -> String` and
    `open(&self, sealed: &str) -> Result<String>`.
  - `github::pkce() -> (verifier: String, challenge: String)` (S256).

- [ ] **Step 1: Write the failing tests.**
  - `membership_active_admin_is_owner`
  - `membership_active_member_is_member`
  - `membership_pending_is_lost`
  - `membership_billing_manager_is_lost`
  - `membership_404_is_lost`
  - `membership_403_sso_is_lost`
  - `membership_403_ratelimited_is_unreachable`
  - `membership_429_is_unreachable`
  - `membership_500_is_unreachable`
  - `timeout_is_unreachable`: wiremock delay of 6 s
  - `token_error_in_200_body_is_lost`: `{"error":"bad_refresh_token"}`
  - `incorrect_client_credentials_is_unreachable`
  - `exchange_sends_code_verifier`: wiremock matches the form body
  - `seal_round_trips`
  - `open_with_other_secret_fails`
  - `pkce_challenge_is_s256_of_verifier`: RFC 7636 appendix B vector
  - `refuses_start_without_any_login_method`
  - `github_env_vars_load`
  - `no_admin_row_without_password`
- [ ] **Step 2:** Run `cargo test -p curator-server github:: --lib`, and
  `--test config --test bootstrap`. Expected: FAIL.
- [ ] **Step 3:** Implement. Add the dependencies with `cargo add`.
- [ ] **Step 4:** Run `cargo test --workspace` and `just lint`. Expected:
  PASS. Existing tests set `admin_password`, so they are unaffected.
- [ ] **Step 5:** Commit with message `feat(server): GitHub client, config and token sealing`.

---

### Task 2: Users, sessions and principals

**Files:**
- Create `crates/server/migrations/0002_github_auth.sql`:
  - `users`: columns per the spec's data model, `role` text with a check
    constraint (`'owner'`, `'member'`, `'none'`), and `github_id` unique.
  - `sessions`:
    - `DELETE FROM sessions`
    - `admin_id` becomes nullable
    - add `user_id bigint NULL REFERENCES users(id) ON DELETE CASCADE`
    - add the check `num_nonnulls(admin_id, user_id) = 1`
  - `login_attempts`: `id` text PK, `state`, `code_verifier`, `next`,
    `expires_at`.
  - `api_tokens`: add `created_by_user_id bigint NULL REFERENCES users(id)`.
- Create `crates/server/src/auth/users.rs`. It holds the model functions.
- Modify:
  - `auth/mod.rs`:
    - `Principal` gains `user_id: Option<i64>` and `role: Role`
    - add `enum Role { Owner, Member }`, plus `Role::allowed_scopes()`
    - add `Principal::kind`
  - `auth/session.rs`:
    - session principal for GitHub users
    - `me` returns role and kind
    - password login returns 404 when `admin_password` is unset
  - `admin/*.rs`: the GET handlers for repos, repo, crates, crate detail,
    resolve and stats require `Scope::Read` through a new
    `admin::reader(&principal)`. Audit and settings stay admin.
- Modify `crates/core/src/api.rs`:
  - `Me { username, role: String, kind: String }`
  - `AuthMethods { github: bool, password: bool }`
- Tests: `tests/github_auth.rs` (new) and `tests/admin_api.rs` (extend).

**Interfaces:**
- Produces:
  - `users::upsert(pool, github_id, login, role, pair: &SealedPair) -> Result<i64>`
  - `users::get(pool, id) -> Result<Option<UserRow>>`
  - `users::set_role(…)`
  - `users::lose_access(pool, id, audit_action: &str, reason: &str) -> Result<()>`.
    It sets role none, deletes the user's sessions and writes the audit
    entry, all in one transaction.
  - `session::create_for_user(pool, user_id) -> Result<String /*cookie*/>`
  - `UserRow { id, github_id, login, role, role_checked_at, last_ok_check_at, access_token_enc, access_expires_at, refresh_token_enc, refresh_expires_at }`
  - Actor for GitHub users: `github:<login>`.

- [ ] **Step 1: Write the failing tests.** For the member and owner cases,
  insert the users and sessions directly through `users::upsert` and
  `create_for_user`.
  - `member_session_reads_admin_get_routes`
  - `member_session_forbidden_on_writes_audit_settings`
  - `owner_session_has_admin`
  - `me_reports_role_and_kind`: GitHub owner, GitHub member, password admin,
    token
  - `password_login_404_when_disabled`
  - `migration_keeps_password_admin_tokens`
- [ ] **Step 2:** Run `cargo test -p curator-server --test github_auth --test admin_api`.
  Expected: FAIL.
- [ ] **Step 3:** Implement. Grep for `"admin"` actor matching and confirm
  there is none.
- [ ] **Step 4:** Run `cargo test --workspace` and `just lint`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): users, GitHub sessions and read-scoped admin views`.

---

### Task 3: Sign-in flow

**Files:**
- Create `crates/server/src/auth/github_login.rs`. It holds `methods`,
  `start` and `callback`. Register the routes and their OpenAPI entries in
  `lib.rs` next to the existing `session::` routes.
- Modify `crates/server/src/testing.rs`:
  - `TestApp` gains `github: Option<MockServer>`
  - add `spawn_with_github(pool, org: &str) -> TestApp`, which configures
    client id `test-client`, secret `test-secret` and the mock URLs
  - add `mock_github_user(&MockServer, login, id, role: &str /*"admin"|"member"|"none"|"pending"*/)`,
    which mounts the token, user and membership endpoints
  - add `github_login(&TestApp, login) -> String /*session cookie*/`,
    which drives `/start`, then `/callback`
- Tests: `tests/github_auth.rs`.

**Interfaces:**
- Consumes the Task 1 client and the Task 2 users and sessions.
- `GET /api/v1/auth/methods` returns `AuthMethods`.
- `GET /api/v1/auth/github/start?next=` does the following:
  - inserts a `login_attempts` row (10 min expiry); it answers 503 when 1000
    or more are unexpired, and prunes expired rows first
  - sets the `curator_login` cookie: HttpOnly, SameSite=Lax, Path
    `/api/v1/auth/github`, Max-Age 600, and Secure as for the session cookie
  - answers 302 to the authorize URL
- `GET /api/v1/auth/github/callback?code&state`:
  - The attempt is single-use and is deleted on read.
  - **On success** it answers 200 with HTML containing
    `<meta http-equiv="refresh" content="0;url=<next>">`, a
    `Content-Security-Policy: default-src 'none'` header, the session
    `Set-Cookie`, and a cleared `curator_login` cookie.
  - **On refusal** it answers 403 HTML with the spec's message. A pending
    membership reads "Your GitHub account <login> is not a member of <org>."
    An SSO refusal adds: "Authorise the curator app for <org>'s single
    sign-on and try again." It writes the audit entry `auth.denied`.
  - **On a bad state or missing cookie** it answers 400 HTML: "This sign-in
    link has expired. Start again."
  - `next` is sanitised with the same rules as the web UI's `safeNext`
    (port that function to Rust with its test table).

- [ ] **Step 1: Write the failing tests:**
  - `methods_reflect_config`
  - `start_redirects_with_pkce_and_state`
  - `start_requires_public_url`
  - `callback_returns_page_not_redirect`: asserts 200, the meta refresh,
    Set-Cookie and the CSP
  - `owner_login_gets_admin`
  - `member_login_gets_read`
  - `non_member_refused_and_audited`
  - `pending_member_refused`
  - `state_reuse_refused`
  - `state_mismatch_refused`
  - `next_is_sanitised`: `//evil.com` becomes `/`
  - `login_attempts_capped`
  - `rename_keeps_same_user`: same id, new login
- [ ] **Step 2:** Run `cargo test -p curator-server --test github_auth`.
  Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace` and `just lint`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): GitHub sign-in flow`.

---

### Task 4: Keeping roles current

**Files:**
- Create `crates/server/src/auth/access.rs`.
- Modify:
  - `auth/extract.rs`: after resolving a session or token principal, call
    `access::effective(state, principal, need_hint)`. For tokens, add
    `auth/tokens.rs`: `verify` returns `created_by_user_id`.
  - `auth/mod.rs`: `require` uses effective scopes.
  - `state.rs`: `AppState` gains `github: Option<github::Client>`,
    `sealer: Option<Sealer>`, and `role_checks: SingleFlight`, keyed by user
    id. Generalise the singleflight key if it is needed.
- Tests: `tests/github_access.rs` (new).

**Interfaces:**
- Produces:
  - `access::effective(state: &AppState, user_id: i64) -> Result<EffectiveRole, AppError>`
  - `enum EffectiveRole { Owner, Member, ReadOnlyDuringOutage, None }`
  - `EffectiveRole::scopes() -> &'static [Scope]`
- Behaviour:
  - **Fresh role** (`role_checked_at` within the interval): use the stored
    role.
  - **Stale role:**
    - Spawn a background `check(user_id)`, single-flight.
    - Return the stored role. Exception: an owner whose `last_ok_check_at`
      is older than `outage_grace_secs` gets `ReadOnlyDuringOutage`.
  - **Very stale** (`role_checked_at` older than 24 h): await the check,
    with a 5 s timeout, before answering.
  - `check(user_id)`:
    - Locks the user row FOR UPDATE.
    - Refreshes the token pair when it is within 300 s of expiry, and
      stores the new pair in the same transaction.
    - Calls membership.
    - On `Ok`: set role, `role_checked_at` and `last_ok_check_at`.
    - On `Lost`: `users::lose_access`.
    - On `Unreachable`: set only `role_checked_at` to now − interval + 60 s,
      so the next retry comes after 60 s.
    - On a decryption failure: `lose_access(…, "auth.reauth_required", …)`.
  - The password admin and NULL-creator tokens skip all of this.
  - For a token whose creator is `None`, or whose credential is lost on a
    public read with `require_auth_for_read` off, answer as anonymous.

- [ ] **Step 1: Write the failing tests.** Use the Task 3 harness and
  advance time by updating `role_checked_at` in SQL.
  - `fresh_role_makes_no_github_call`
  - `stale_role_served_then_rechecked_in_background`
  - `demotion_drops_admin`
  - `removal_deletes_sessions_and_blocks_tokens`
  - `refresh_rejected_is_lost`
  - `outage_within_grace_keeps_owner`
  - `outage_past_grace_keeps_read_drops_publish`
  - `unreachable_backs_off_60s`
  - `refresh_is_single_flight_and_rotates`: 10 concurrent requests cause
    exactly 1 refresh call, and the next refresh sends the new token
  - `undecryptable_tokens_require_reauth`
  - `anonymous_read_never_calls_github`
- [ ] **Step 2:** Run `cargo test -p curator-server --test github_access`.
  Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace` and `just lint`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): periodic org-role checks with outage rules`.

---

### Task 5: Tokens capped by their creator

**Files:**
- Modify `auth/tokens.rs` and `admin/tokens.rs`:
  - `create` records `created_by_user_id`
  - members may only request `[read]`
  - `list` filters to the caller's own tokens for members
  - `revoke` is allowed for owners, and for members on their own tokens
- Modify `crates/core/src/api.rs`: `TokenInfo.created_by: Option<String>`.
  It holds the GitHub login, or `admin` when the creator is NULL.
- Tests: `tests/github_access.rs` and `tests/admin_api.rs`.

**Interfaces:**
- Token use: effective scopes = token scopes ∩ the creator's
  `EffectiveRole::scopes()`, using `access::effective` from Task 4.
- Token creation route: members get 403 with the detail
  `members can only create read tokens` for any non-read scope.

- [ ] **Step 1: Write the failing tests:**
  - `member_cannot_create_publish_token`
  - `member_creates_read_token`
  - `member_lists_only_own_tokens`
  - `member_cannot_revoke_others`
  - `token_capped_by_creator_role`: an owner's publish token is refused for
    publish after demotion, and still reads
  - `token_of_removed_creator_forbidden`
  - `null_creator_token_unchanged`
  - `token_info_shows_creator`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace` and `just lint`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(server): tokens capped by their creator's org role`.

---

### Task 6: CLI and client

**Files:**
- Modify:
  - `crates/client/src/lib.rs`: `methods()`, and update the `Me` DTO.
  - `crates/cli/src/cmd/login.rs`:
    - `curator login --token <t>` verifies the token with `me()`, then saves
      it.
    - Without `--token`, call `methods()`. If the password method is off,
      print to stderr `error: password login is disabled. Create a token in
      the web UI and run \`curator login --token <token>\`.` and exit 1.
  - `crates/cli/src/cmd/stats.rs`: `status` prints `role: <role>`.
  - `crates/cli/tests/cli.rs`.
- MCP: no change. Recompile to pick up the DTO change.

- [ ] **Step 1: Write the failing tests:**
  - `login_with_token_saves_config`: the file is 0600
  - `login_with_bad_token_fails_without_saving`
  - `login_without_password_method_explains`
  - `status_shows_role`
- [ ] **Step 2:** Run the tests. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test --workspace` and `just lint`. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(cli): login with a token; show role`.

---

### Task 7: Web UI

**Files:**
- Regenerate `web/app/types/api.d.ts` with `npm run gen:api` against a local
  server configured with a dummy `[github]` section.
- Modify:
  - `web/app/pages/login.vue`:
    - load `/api/v1/auth/methods`
    - show the "Sign in with GitHub" button (an `<a>` to
      `/api/v1/auth/github/start?next=<safeNext>`)
    - the password form sits behind a disclosure labelled "Sign in with the
      admin password", shown only when enabled
    - `?reason=expired` shows "Your session ended. Sign in again."
  - `web/app/middleware/auth.global.ts` and `useApi.ts`: a 401 navigates to
    `/login?reason=expired&next=…`.
  - `web/app/layouts/default.vue`: show the login and role, and hide Audit
    and Settings for members.
  - `useMe()` (new composable): `isOwner`.
  - `web/app/pages/repos/[name]/index.vue`, `components/MemberOrder.vue`
    and `pages/crates/[repo]/[name].vue`: hide write controls when not an
    owner.
  - `web/app/pages/tokens.vue`: members see only the `read` scope option.
    Add a "Created by" column.
  - `web/app/pages/settings.vue`: under Public URL, add "If you use GitHub
    sign-in, update the GitHub App's callback URL when you change this."
- Tests: `web/tests/login.test.ts`, `web/tests/member-view.test.ts` (new)
  and `web/tests/tokens.test.ts`.

- [ ] **Step 1: Write the failing tests:**
  - `shows_github_button_when_enabled`
  - `hides_password_form_when_disabled`
  - `expired_reason_message`
  - `member_sees_no_write_controls`: repo, member order and crate pages
  - `member_nav_hides_audit_and_settings`
  - `member_token_scope_read_only`
  - `tokens_show_created_by`
- [ ] **Step 2:** Run `cd web && npm test`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `npm test`, `npm run typecheck` and `npm run lint`.
  Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(web): GitHub sign-in and member view`.

---

### Task 8: Real-browser sign-in, docs and live check

**Files:**
- Create `web/e2e/github-stub.mjs`: a tiny Node HTTP server, used only in
  the e2e test.
  - `/login/oauth/authorize` redirects straight back to `redirect_uri`
    with `code=stub` and the given `state`.
  - `/login/oauth/access_token` returns a token pair.
  - `/user` and `/user/memberships/orgs/{org}` return an owner.
- Modify:
  - `scripts/web-e2e.sh`: start the stub on `127.0.0.1:18091` and configure
    the server with `CURATOR_GITHUB_*` pointing at it.
  - `web/e2e/smoke.spec.ts`: add a `github sign-in` test that clicks
    "Sign in with GitHub" and lands on the dashboard signed in as the stub
    user. Run it in Chromium and Firefox; install Firefox for Playwright.
- If the session cookie is not sent after the callback page in either
  browser, change the session cookie to `SameSite=Lax` (spec permission),
  and record that in the report.
- Modify `README.md`: add a "GitHub sign-in" section with the GitHub App
  setup steps from the spec, the config keys, and the outage rule in one
  sentence.
- Live check (done with the owner, recorded in the ledger): the owner creates
  the GitHub App and runs the server locally with it, then signs in once. The
  check passes when curator records role `owner`. If the membership call
  needs any permission beyond "Members: read", stop and ask the owner.

- [ ] **Step 1:** Write the stub and the e2e test. Run `just web-e2e`.
  Expected: FAIL until the wiring is done.
- [ ] **Step 2:** Make it pass in both browsers.
- [ ] **Step 3:** Run `just lint`, `just test`, `cd web && npm test && npm run typecheck`,
  `just e2e`, `just web-e2e` and `podman build -t curator:dev .`.
  Expected: all pass.
- [ ] **Step 4:** Commit with message `test(web): real-browser GitHub sign-in; docs`.
- [ ] **Step 5:** Live check with the owner. This is a controller step and
  needs no code unless it finds a problem.
