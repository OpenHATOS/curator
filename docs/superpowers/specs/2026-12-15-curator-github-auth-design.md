# Curator: sign in with GitHub (org-based authorization)

Status: draft for owner review. The owner has decided the outage rule (read never expires).
Builds on: `2026-12-15-curator-cargo-registry-design.md` (the "Auth" section)

## Intent

Today curator has one built-in admin who signs in with a password from
config. The owner wants to sign in with their GitHub account instead. What a
person may do is decided by their membership in one configured GitHub
organization:

- org **owners** get full admin
- other org **members** get read access
- everyone else is refused

For now the only real user is the owner (plus CI using tokens). The design
must still be correct for org members, because that is what it is for.

## Goals

- "Sign in with GitHub" in the web UI, using a **GitHub App** (owner's choice).
- Authorization comes from the user's role in the configured org:
  `admin` (owner) → admin; `member` → read; anything else → no access.
- Role changes on GitHub take effect without a fresh login. Curator
  re-checks the role periodically using the app's refreshable user tokens.
- Every API token records who created it. A token can never do more than
  its creator currently may. When the creator loses access, their tokens
  stop working.
- The admin password remains an optional fallback ("break glass"). It is
  only enabled when `admin_password` is set.
- The audit log names the GitHub user.

## Non-goals

- Other identity providers (GitLab, OIDC, LDAP).
- GitHub teams or per-repository permissions. The org role is the only input.
- A publish-level role for members. Members are read-only. Publishing is
  done with tokens created by an owner (or by the password admin).
- GitHub login in the CLI (device flow). The CLI keeps using curator tokens:
  `curator login --token <t>` saves a token created in the web UI (see CLI).
- Multiple orgs.

## Anti-goals (this would be a failure even if it works)

- A person removed from the org, or demoted from owner, keeps admin power
  for days.
- A GitHub outage locks CI out of reading crates. Curator exists to keep
  builds working when upstreams are down.
- Curator holds a GitHub credential that can do more than read org
  membership.
- Login silently fails because of cookie rules (see "Callback and cookies").

## Constraints

- Everything in the base design's constraints still applies: Rust 1.100,
  edition 2024, axum, sqlx runtime queries, Postgres 17, Nuxt 4 SPA served
  statically.
- No third-party requests from the browser except the redirect to GitHub's
  own authorize page.
- `cargo` cannot do browser login, so cargo and CI always use curator tokens.

## Approaches considered

- **A. GitHub OAuth App with `read:org`.** The smallest setup, but the scope
  exposes all of the user's orgs. Orgs with OAuth app restrictions need extra
  approval. The role is only checked at login.
- **B. GitHub App with "Members: read" (chosen by the owner).** This is the
  narrowest permission and GitHub's recommended path. User tokens expire
  after 8 hours and come with a refresh token, which lets curator re-check
  the role. The app must be installed on the org.
- **C. A login proxy (oauth2-proxy) in front.** Dropped. It proves identity
  but not the org role, so curator would still have to call GitHub, and
  there would be one more service to run.

## Configuration

New optional `[github]` section. Each key also has a `CURATOR_GITHUB_*` env
form, following the existing figment layering:

```toml
[github]
client_id = "Iv23li..."          # GitHub App client ID
client_secret = "..."            # GitHub App client secret (redacted in Debug)
org = "OpenHATOS"                # org login name, case-insensitive
# role_check_interval_secs = 3600   # re-check the role after this long
# outage_grace_secs = 86400         # elevated access lasts this long without a successful check; read never expires
# web_url = "https://github.com"     # overridable for GHES and tests
# api_url = "https://api.github.com"
```

- GitHub login is enabled when `client_id`, `client_secret` and `org` are
  all set.
- Password login is enabled when `admin_password` is set (unchanged).
- The server refuses to start if neither is enabled. The error names both
  options.
- GitHub login needs the public URL, which builds the redirect URI. If the
  effective public base is not known, `/auth/github/start` returns a clear
  error telling the admin to set `public_url`. (My call: deriving it from
  request headers behind a proxy is error-prone.)

### GitHub App setup (documented in the README)

1. Org settings → Developer settings → GitHub Apps → New.
2. Callback URL: `<public_url>/api/v1/auth/github/callback`.
3. Turn on "Expire user authorization tokens". Do not turn on "Request user
   authorization during installation".
4. Webhook: off.
5. Permissions: Organization → **Members: Read-only**. Nothing else.
6. Install the app on the org. Generate a client secret.
7. Put the client ID, client secret and org into curator's config.

## Roles and what they allow

| Org membership (`GET /user/memberships/orgs/{org}`) | curator role | Allowed scopes |
|---|---|---|
| `state: active`, `role: admin` | owner | read, publish, admin |
| `state: active`, `role: member` | member | read |
| pending, 404 (not a member / outside collaborator), any other role | none | refused |

The password admin is treated as an owner.

What a **member** can see and do in the web UI and admin API:
- Dashboard, repositories (read-only), crate browser and crate pages,
  resolution explainer, Setup page.
- Create, list and revoke their own tokens. They can only create `read`
  tokens.
- Members cannot see the audit log, settings or other users' tokens. They
  cannot change anything else. (My call: the audit log and settings can
  reveal operational details.)

The server enforces all of this. The UI hides controls the user can't use,
but that is cosmetic.

Admin API read routes (`GET` repos, crates, crate detail, resolve, stats)
move from "admin scope" to "read scope". Every write route stays admin
scope, except token routes, which follow the rules above. `GET /audit` and
`GET /settings` stay admin scope.

## Sign-in flow

1. The login page asks `GET /api/v1/auth/methods` and gets
   `{github: bool, password: bool}`. It shows "Sign in with GitHub" when
   enabled. The password form is shown only when the password is enabled,
   behind a "Sign in with the admin password" disclosure.
2. The browser goes to `GET /api/v1/auth/github/start?next=<path>`. The server:
   - creates a random `state` and a PKCE `code_verifier`
   - stores them, with the sanitised `next`, in a `login_attempts` row that
     expires after 10 minutes
   - sets a short-lived `curator_login` cookie containing the attempt id,
     with HttpOnly, SameSite=Lax, Path `/api/v1/auth/github`
   - redirects (302) to `{web_url}/login/oauth/authorize` with `client_id`,
     `redirect_uri`, `state` and `code_challenge` (S256)
3. GitHub redirects to `GET /api/v1/auth/github/callback?code&state`. The
   server:
   - matches the cookie's attempt id and `state`, which must be single-use
     and unexpired
   - exchanges `code` at `{web_url}/login/oauth/access_token` with
     `client_id`, `client_secret`, `code`, `redirect_uri` and
     `code_verifier`, and gets back an access token, `expires_in`, a
     refresh token and `refresh_token_expires_in`
   - calls `GET {api_url}/user` for the login and numeric id
   - calls `GET {api_url}/user/memberships/orgs/{org}` for the state and
     role
   - if the role is none, shows an error page: "Your GitHub account
     <login> is not a member of <org>." Nothing is stored except an audit
     entry `auth.denied`.
   - otherwise upserts the user (keyed by the GitHub numeric id, so a
     rename is the same person), stores the refresh token encrypted, sets
     `role` and `role_checked_at`, creates a session and writes the audit
     entry `auth.login`
4. Callback and cookies. The callback arrives as a cross-site navigation, so
   it must not answer with a 302 to the app. A browser treats that whole
   redirect chain as cross-site, so the `SameSite=Strict` session cookie
   would not be sent on the next request and the login would appear to
   fail. The callback instead returns a tiny same-origin HTML page that
   sets the session cookie and navigates to `next` with
   `<meta http-equiv="refresh">`. The page carries a strict CSP and no
   inline script. This must be covered by the browser smoke test.

`next` uses the same rule as the web UI's `safeNext`: it must be a
same-origin path beginning with `/`. Otherwise it becomes `/`.

Cookie details (my calls):
- Both cookies get `Secure` when the effective public URL is https, as
  today. A plain http public URL is allowed, for local use.
- If the browser smoke test shows that the `SameSite=Strict` session cookie
  is not sent after the callback page's navigation, the builder may change
  the session cookie to `SameSite=Lax`. Lax still blocks cross-site POSTs.
  The builder records the change in the plan's ledger.

Redirect URI (my call): it is built only from the configured public URL,
meaning config `public_url` or the admin setting, never from the `Host`
header. It must match the GitHub App's callback URL exactly. The Settings
page notes that changing the public URL requires updating the GitHub App's
callback. With no public URL, `/auth/github/start` errors.

`login_attempts` (my call): at most 1000 unexpired rows. Beyond that,
`/start` answers 503 "too many pending sign-ins". Expired rows are pruned
on each insert. There is no other rate limit.

## Keeping roles current

- On each authenticated request (session or token), if the user's
  `role_checked_at` is older than `role_check_interval_secs` (default
  3600), curator re-checks the role. The check:
  - runs at most once at a time per user (single-flight); other requests
    wait for its result
  - refreshes the GitHub access token if it has expired, using the stored
    refresh token, and stores the new tokens
  - calls the membership endpoint and updates `role` and `role_checked_at`
- **Lost access** means GitHub definitively answers 404 or not-active, or
  the refresh token is rejected (revoked or expired). When that happens:
  - the role becomes none
  - all of the user's sessions are deleted
  - the request is refused (401 for a session, 403 for a token)
  - an `auth.role_lost` audit entry is written
- **GitHub unreachable** means a network error, a timeout, a 5xx or rate
  limiting. Curator keeps the last known role and retries at the next
  request after a 60 s backoff. **Owner decision:** read access never
  expires during an outage. Elevated access (publish and admin) expires
  `outage_grace_secs` (default 24 h) after the last successful check. After
  that the user is treated as a member, with read only, until a check
  succeeds. CI keeps building through any GitHub outage, and a stale owner
  cannot publish or administer for more than a day.
- A demotion from owner to member takes effect at the next check. The
  token rule below applies immediately after.

### Classifying GitHub answers (my calls)

| Answer | Meaning |
|---|---|
| membership 200 with `state: active` and `role` admin or member | role set |
| membership 200 with `state: pending`, another `role` (for example billing_manager), or 404 | **lost access** |
| membership 403 with an `X-GitHub-SSO` header | **lost access**. The UI message tells the user to authorise the app for the org's SSO. |
| membership 403 because the org blocked the app (no rate-limit headers) | **lost access** |
| 403 or 429 with `x-ratelimit-remaining: 0` or `retry-after` | unreachable |
| 401 on an API call | refresh once, then re-classify. If the refresh fails definitively, **lost access**. |
| token endpoint: any `error` in the body (`bad_refresh_token`, `incorrect_client_credentials`, and so on), **even with HTTP 200** | **lost access**, except `incorrect_client_credentials`, which is a server misconfiguration. That one is logged at error level and treated as unreachable. |
| network error, timeout (5 s per GitHub call), 5xx | unreachable |
| stored tokens cannot be decrypted (client secret rotated) | **re-authentication required**: same as lost access, but audited as `auth.reauth_required` |

### Refresh-token rotation (my calls)

GitHub refresh tokens are single-use: each refresh returns a new pair and
the old refresh token stops working. Curator:

- runs as **one server process**. This is a stated deployment constraint,
  and the in-memory single-flight per user relies on it
- additionally takes a row lock on the user (`SELECT ... FOR UPDATE`) for
  the refresh and stores the new pair in the same transaction as the call's
  result
- refreshes only when the access token is expired or within 5 minutes of
  expiry

The 6-month refresh-token lifetime restarts with every refresh. A token
whose creator's chain is used at least once in 6 months therefore never
needs the creator to sign in again.

### Where the check runs (my calls)

- The check runs only for requests that carry a credential (a session or a
  token). Anonymous reads, when `require_auth_for_read` is off, never call
  GitHub.
- If the role is stale but still within its validity (fresh, or in the
  outage rules above), the request is served on the last known role and the
  check runs in the background. GitHub latency never sits in the cargo
  download path.
- The request waits for the check only when the stored role can no longer
  be used: elevated access past the grace period, or a first request after
  `role_checked_at` is older than 24 h.
- A credential found to have lost access on a public read (with
  `require_auth_for_read` off) is answered as if anonymous, matching what
  an anonymous client would get.

## Tokens

- `api_tokens` gains `created_by_user_id` (nullable FK to `users`). Tokens
  created by the password admin, and tokens that existed before this
  change, have it NULL and behave as today.
- Creating a token: a member may only request `read`. An owner (or the
  password admin) may request any scope.
- Using a token: the effective scopes are the token's scopes intersected
  with the creator's current allowed scopes. The creator's role is re-checked
  with the rules above.
  - An owner's publish token used for CI becomes a read token if the owner
    is demoted.
  - It stops working entirely if they leave the org.
- Listing: owners see all tokens, members see their own. The list shows the
  creator.
- Tokens with a NULL creator (from the password admin, or created before
  this change) keep their scopes even if password login is later disabled.
  They were created by an owner, and an owner can revoke them. (My call.)
- There is no per-user cap on the number of tokens. (My call: there is one
  user today.)
- Revoking: owners revoke any token, members revoke their own.

## Data model changes (one new migration)

- **`users`:**
  - `id`
  - `github_id` (bigint, unique)
  - `login`
  - `role` (`owner` | `member` | `none`)
  - `role_checked_at`
  - `last_ok_check_at`
  - `access_token_enc`, `access_token_expires_at`
  - `refresh_token_enc`, `refresh_token_expires_at`
  - `created_at`, `last_login_at`
- **`sessions`:** `admin_id` becomes nullable. Add `user_id` (nullable FK
  to `users`, on delete cascade). A check constraint requires exactly one
  of the two.
- **`login_attempts`:** `id`, `state`, `code_verifier`, `next`,
  `expires_at`. Expired rows are pruned when a new attempt is created.
- **`api_tokens`:** add `created_by_user_id`.
- **Token encryption:** GitHub tokens are encrypted with AES-256-GCM. The
  key is derived from `client_secret` with HKDF-SHA256 (info
  `curator/github-token`). (My call: this avoids a new secret to manage.
  Rotating the client secret makes the stored tokens unreadable. Those users
  then count as "lost access" until they sign in again, which is
  acceptable.)

## API changes

- `GET /api/v1/auth/methods` → `{github: bool, password: bool}` (no auth).
- `GET /api/v1/auth/github/start`, `GET /api/v1/auth/github/callback`.
- `GET /api/v1/auth/me` → `{username, role: "owner"|"member", kind:
  "github"|"password"|"token"}`. For a token, `username` is
  `token:<name>` as today.
- `POST /api/v1/auth/login` (password) returns 404 when password login is
  disabled.
- Token DTOs gain `created_by: Option<String>` (GitHub login, or `admin`).
- Audit actor strings: `github:<login>`, `admin`, `token:<name>`.
- The OpenAPI spec and the generated UI types are updated.

## Web UI changes

- **Login page:** shows a GitHub button and the password disclosure,
  depending on `/auth/methods`. It shows errors returned from the callback.
- **Layout:** shows the GitHub login and the role. Navigation items for
  audit and settings are hidden for members.
- **Write controls:** hidden for members on the repo pages (edit, delete,
  members, publish target) and on the crate pages (override, delete,
  release).
- **Tokens page:** the scope choice is limited to `read` for members. A
  "Created by" column is added.
- **Error handling:** a 403 from the API shows the server's detail as a toast
  (unchanged behaviour).

## CLI and MCP

- `curator login --token <t>` saves the URL and token without a password.
  It verifies the token with `/auth/me` first.
  - Plain `curator login` still uses the password when it is enabled.
  - Otherwise it says: "Password login is disabled. Create a token in the
    web UI and run `curator login --token <token>`."
- `curator status` prints the role.
- MCP: no change. It uses whatever token it is given.

## Testing

- GitHub is mocked with wiremock in tests. `web_url` and `api_url` point at
  the mock.
- **Server integration tests:**
  - owner login gets an admin session, member login gets a read session,
    and a non-member or pending member is refused and audited
  - a bad or reused `state` is refused
  - `next` is sanitised
  - the callback page sets the cookie and does not use a 302
  - re-check paths:
    - demotion: owner → member, admin routes give 403
    - removal: sessions deleted, tokens give 403
    - refresh token rejected
    - GitHub 500 within the grace period: last role kept
    - GitHub 500 after the grace period: publish and admin are refused,
      read still works
    - single-flight: concurrent requests cause one GitHub call
  - token creation and use:
    - a member is refused a publish token
    - the effective scope is the intersection
    - NULL-creator tokens are unchanged
  - members get 403 on audit, settings and write routes, and 200 on read
    routes
  - the server refuses to start with neither login method configured
- **Web unit tests:**
  - the login page shows the right methods
  - member-hidden controls
  - token scope limited for members
- **Browser smoke test:** a full GitHub sign-in against a stub GitHub
  server (a tiny authorize page that redirects back). It checks that the
  session cookie survives the cross-site callback.

## Implementation notes (my calls)

- **Verify the membership endpoint first.** The first task proves, against
  real GitHub, that `GET /user/memberships/orgs/{org}` works with a GitHub
  App user token when the app has only "Members: read". The test is a
  manual check with the owner's app, recorded in the plan ledger. If it
  needs more, the fallback is `GET /orgs/{org}/members/{login}` plus
  `GET /orgs/{org}/memberships/{login}`. If any extra permission is
  needed, stop and ask the owner before granting it.
- **`Principal`** gains `user_id: Option<i64>` and `role`. The password
  admin and NULL-creator tokens have `user_id: None`. The password admin's
  allowed scopes are read, publish and admin.
  - Nothing matches on actor strings today (the builder confirms this with
    grep). Existing audit rows keep `admin`.
- **Sessions** keep their 7-day lifetime. Sessions also end when access is
  lost. A 401 sends the UI to `/login?reason=expired`. When access was
  lost, the callback or the API detail explains why.
- **Migration.** It deletes existing sessions, which forces one re-login.
  The `admin_user` row is still created by bootstrap only when
  `admin_password` is set, as today. Existing rows are kept.
- **SAML SSO** orgs are supported only to the extent of the 403 rule
  above. Curator does not drive the SSO flow.
- **API types.** `npm run gen:api` is re-run and the generated types are
  committed, as in Plan 3.

## Left to the builder

- Module layout inside `crates/server/src/auth/`.
- The exact HTML of the callback page, within the rules above.
- How the single-flight is keyed. Reuse the existing singleflight module if
  it fits.
- The migration's exact SQL, including how existing sessions are migrated.
  They can simply be deleted, which forces a re-login.
