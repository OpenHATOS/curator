# curator
A package repo/cache/scanning tool

## Quick start

Requirements: Rust 1.100 (see `rust-toolchain.toml`), podman with podman-compose,
and `just`.

```sh
just db-up      # Postgres 17 on localhost:54330
just server     # runs curator-server with curator.example.toml on 127.0.0.1:8080
```

The server creates the default repositories `crates-io` (pull-through cache of
crates.io), `private` (local) and `rust` (virtual, searches `private` first, then
`crates-io`).

The server needs a way to sign in, so it refuses to start unless one is set:

- `admin_password` in the config file (or `CURATOR_ADMIN_PASSWORD`). When it is
  set, the server creates the `admin` user with this password. The example
  config sets it to `change-me`.
- Or a complete `[github]` section (`client_id`, `client_secret` and `org`, or
  the matching `CURATOR_GITHUB_*` variables). A partly written section is an
  error, and the message names the missing keys.

The server does not generate a password. Sign in as `admin` with
`POST /api/v1/auth/login`.

To run the container image instead:

```sh
just image
podman run --rm --network host \
  -e CURATOR_DATABASE_URL=postgres://curator:curator@localhost:54330/curator \
  -e CURATOR_ADMIN_PASSWORD=change-me \
  curator:dev
```

## Web UI

The admin UI is a static single-page app in `web/` (Nuxt 4 and Nuxt UI, no
server-side rendering). The server serves it from `CURATOR_STATIC_DIR`. The
container image builds it into `/app/ui`.

- `just web` starts the Nuxt dev server on port 3000. It proxies `/api` and
  `/r` to `127.0.0.1:8080`, so run `just server` in another terminal first.
- `just build-ui` installs the web dependencies with `npm ci` and writes the
  static build to `web/.output/public`.
- `just web-e2e` builds the UI, starts `curator-server` on `127.0.0.1:18090`
  with a fresh `curator_web_e2e` database, and runs the Playwright smoke test
  in `web/e2e` against it. It needs `just db-up` and the Chromium and Firefox
  browsers from `npx playwright install chromium firefox`.

Sign in as `admin`. The password is `admin_password` from the config file, or
`CURATOR_ADMIN_PASSWORD`, which takes precedence. The `admin` user is created
only once. Changing the setting later does not change an existing admin user.

## GitHub sign-in

Curator can sign users in with a GitHub App and authorize them from their
membership in one GitHub organization: org owners get full `owner` access
(read, publish, admin), other active org members get `member` access (read
only), and everyone else is refused. Set `public_url` (in the config file or
in admin settings) before using GitHub sign-in.

### GitHub App setup

1. Org settings → Developer settings → GitHub Apps → New.
2. Callback URL: `<public_url>/api/v1/auth/github/callback`.
3. Turn on "Expire user authorization tokens". Do not turn on "Request user
   authorization during installation".
4. Webhook: off.
5. Permissions: Organization → **Members: Read-only**. Nothing else.
6. Install the app on the org. Generate a client secret.
7. Put the client ID, client secret and org into curator's config.

### Configuration

```toml
[github]
client_id = "Iv23li..."              # or CURATOR_GITHUB_CLIENT_ID
client_secret = "..."                # or CURATOR_GITHUB_CLIENT_SECRET
org = "OpenHATOS"                    # or CURATOR_GITHUB_ORG
# role_check_interval_secs = 3600    # or CURATOR_GITHUB_ROLE_CHECK_INTERVAL_SECS
# outage_grace_secs = 86400          # or CURATOR_GITHUB_OUTAGE_GRACE_SECS
# web_url = "https://github.com"     # or CURATOR_GITHUB_WEB_URL
# api_url = "https://api.github.com" # or CURATOR_GITHUB_API_URL
```

While GitHub is unreachable, read access never expires, whereas publish and
admin access expire `min(outage_grace_secs, 86400)` seconds (at most 24 hours;
default 86400 seconds) after the last successful check. Curator runs as a
single server process; single-flight role checks and GitHub refresh-token
rotation rely on one process.

## Cargo setup

Cargo 1.74 or newer is required. Curator uses the sparse protocol only.

1. Create a token for publishing and reading. Use the UI, or the admin API
   (`POST /api/v1/admin/tokens`).
2. Add this to `~/.cargo/config.toml` (or `.cargo/config.toml` in a project).
   Replace `http://127.0.0.1:8080` with your server's public URL:

   ```toml
   [registries.curator]
   index = "sparse+http://127.0.0.1:8080/r/rust/index/"
   credential-provider = ["cargo:token"]

   [source.crates-io]
   replace-with = "curator"
   ```

3. Store the token:

   ```sh
   cargo login --registry curator <token>
   ```

Because `crates-io` is replaced, plain `cargo publish` and `cargo search` refuse
to run. Always pass `--registry`:

```sh
cargo publish --registry curator
cargo search --registry curator my-crate
```

Dependencies stay plain, for example `my-crate = "1"`. They resolve through the
replacement to curator, so private and crates.io crates both work.

## Curation policies

A remote repo (a pull-through cache such as `crates-io`) can refuse to serve
crate versions that break a policy. Local repos are never checked. A virtual
repo is checked through the remote repo that owns the crate name.

Five rules run by default. Each rule can be turned on or off, and set to
`enforce` (blocks) or `dry_run` (reports only).

| Rule             | Default settings                  | Blocks a version when                                                                                                  |
|------------------|-----------------------------------|------------------------------------------------------------------------------------------------------------------------|
| `vulnerable`     | on, enforce                       | a RustSec vulnerability advisory affects it. Unsound advisories count only when `include_unsound` is true (default false). |
| `unmaintained`   | on, enforce                       | a RustSec unmaintained advisory affects it.                                                                            |
| `stale`          | on, enforce, `max_age_months = 18` | it is the latest stable, non-yanked release and was published more than 18 months ago. A version with no known publish date is not blocked. |
| `single_version` | on, enforce                       | the crate has exactly one cached version.                                                                              |
| `immature`       | on, enforce, `min_age_days = 2`   | it was published less than 2 days ago. With no known publish date, the time curator first saw the version is used.     |

Withdrawn advisories never block. CVE relaxation (`relax_cve`, on by default)
lifts an `immature` block for the first cached release that fixes a RustSec
vulnerability which also affects another cached version. Only vulnerability
advisories count, plus unsound ones when `vulnerable` has `include_unsound`
set. Unmaintained and notice advisories never relax. A later release that
follows an earlier fixing release stays subject to `immature`. Set
`relax_min_cvss` to a CVSS score to relax only for advisories at or above that
score. It is unset by default.

**Dry run.** A rule in `dry_run` mode lists the versions it would block, in
`curation evaluate` and the web UI. It changes nothing that cargo sees: the
index and downloads are the same as if the rule were off.

**Waivers.** A waiver exempts a crate from one rule, or from every rule when no
rule is given. It belongs to one remote repo (or a virtual repo that the crate
resolves through). The crate name matches whatever its spelling, so `serde-yaml`
and `serde_yaml` are the same crate. A waiver can cover all versions or only
those matching a semver requirement, such as `<1.0.0`. It needs a reason, and it
can have an expiry time. Expired and revoked waivers stop applying at once.

**Advisory sync.** Curator downloads the RustSec advisory database every
`advisory_sync_interval_secs` seconds (default 21600). Set it to `0` to turn the
background sync off; a manual sync still works. A failed sync keeps the last good
advisories, and enforcement continues on them. The config keys are:

```toml
# advisory_db_url = "https://codeload.github.com/rustsec/advisory-db/tar.gz/refs/heads/main"
# advisory_sync_interval_secs = 21600   # or CURATOR_ADVISORY_SYNC_INTERVAL_SECS
# crates_io_api_url = "https://crates.io"  # used for publish dates
# publish_date_timeout_secs = 3            # per crate lookup
# publish_date_min_interval_ms = 1000     # lookups never overlap; at least this far apart
# crates_io_user_agent = "curator"         # add contact details if you run a public mirror
```

`crates_io_api_url` is used for publish dates, which the sparse index does not
carry. The lookup runs for crates.io upstreams, or whenever this key is set. If
a lookup fails or times out, the date stays unknown, and the rules above say what
they do without it. A 429, a 5xx or a timeout also pauses every lookup for the
`Retry-After` the API gives (60 s when it gives none, at most 600 s).

**What a blocked build looks like.** The server answers `403 Forbidden`, with
the reasons in the body and the rule names in the `X-Curator-Policy` header:

```
X-Curator-Policy: unmaintained
{"errors":[{"detail":"curator: serde_yaml 0.9.34 blocked: unmaintained (RUSTSEC-2024-0320)"}]}
```

Cargo prints the response body when a download fails, so the reason appears in
the build output. The index still lists the blocked version, marked as yanked, so
cargo can resolve other versions.

**CLI.** The `curator curation` commands manage all of this:

```sh
curator curation rules                              # show the rules and their settings
curator curation rule set immature --param min_age_days=5
curator curation rule set stale --mode dry-run
curator curation waiver add --repo crates-io --crate serde_yaml \
  --version-req '<1.0.0' --rule unmaintained --reason 'pinned by an old lockfile' \
  --expires-at 2027-06-30T00:00:00Z
curator curation waiver list
curator curation waiver remove 7
curator curation evaluate crates-io serde_yaml 0.9.34
curator curation blocked --repo crates-io
curator curation advisories status
curator curation advisories sync
curator crate dependents crates-io serde_yaml 0.9.34 --depth 2
curator crate dependencies crates-io serde_yaml 0.9.34
```

`crate dependents` lists the cached crates that depend on a version.
`crate dependencies` lists what that version depends on.

## CLI and MCP

Install the `curator` command-line client and the `curator-mcp` MCP server from
a checkout:

```sh
cargo install --path crates/cli
cargo install --path crates/mcp
```

Both read the server URL and token from `CURATOR_URL` and `CURATOR_TOKEN`, or
from `~/.config/curator/config.toml`. The `--url` and `--token` flags override
both. Prefer the environment variable or the config file to `--token`: a value
given as a flag is visible to other users in the process list (`ps`).

`curator status --json` prints one object, `{"url", "me", "stats"}`, not a bare
DTO. With `--json`, a command that only changes something prints nothing, such
as `repo delete` or `crate delete-version`. The exceptions are `repo create`,
`repo update` and `virtual order`, which print the resulting repo, and `login`,
which still prints its one-line message.

To use the MCP server from Claude Code, add a `.mcp.json` file to the project.
Do not commit a real token; set it locally:

```json
{
  "mcpServers": {
    "curator": {
      "command": "curator-mcp",
      "env": {
        "CURATOR_URL": "https://registry.example.com/",
        "CURATOR_TOKEN": "<token>"
      }
    }
  }
}
```

The MCP tools are read-only by default. Add `"--allow-writes"` to the server's
`args` to register the write tools, such as `set_virtual_members` and
`set_yank_override`. Without that flag they are not registered at all.

Read-scoped tokens work for the repository, crate, resolution, and stats tools
(`list_repositories`, `get_repository`, `search_crates`, `crate_detail`,
`resolve_crate`, and `stats`), whose server routes require `read`. The
`audit_log` tool and the write tools enabled by `--allow-writes` call server
routes that require `admin` scope. When using an `admin` token, `--allow-writes`
is only a client-side guard: the token itself can still change things through
the API. Give the MCP server its own token with the narrowest scope it needs,
and revoke it when it is no longer needed.

## Public URL behind a TLS reverse proxy

When Curator runs behind a TLS reverse proxy, set `public_url` to the address
clients use, for example `https://registry.example.com/`. Set it in the config
file, or in the admin settings. It controls four things:

- the `dl` and `api` URLs in `config.json`, which cargo follows for downloads
  and the API;
- the login URL in the `WWW-Authenticate` challenge that cargo shows;
- the session cookie's `Secure` flag, which is set when the base URL starts
  with `https://`;
- the GitHub App OAuth callback URI (`<public_url>/api/v1/auth/github/callback`),
  which requires `public_url` to be configured explicitly (it is never derived
  from the `Host` header).

Without `public_url`, the base URL is built from the request's `Host` header
over `http://`. Cargo then gets plain HTTP URLs, and the session cookie is not
marked `Secure`, even when clients reach the server over HTTPS.

## Upstream outages

While the upstream is unreachable, Curator answers from its cache. A crate
whose last known upstream answer was "not found" is answered as not found for
as long as the outage lasts. The cached 404 is served instead of an error,
and it stays in effect until the upstream answers again. A crate that was never
cached gets a 503 instead.
