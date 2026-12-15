# Curator Plan 2: Client, CLI and MCP Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Three new crates:
- `curator-client`, a typed admin API client
- `curator-cli`, the `curator` binary
- `curator-mcp`, the `curator-mcp` stdio MCP server, read-only unless started with `--allow-writes`

**Architecture:** Both binaries depend on `curator-client`, which depends on the `curator_core::api` DTOs from Plan 1. Tests run the client and both binaries against a real `curator-server` spawned in-process, reusing the server test harness pattern.

**Tech Stack:**
- `curator-client`: reqwest (rustls, json)
- `curator-cli`: clap (derive, env), comfy-table, directories, toml, anyhow
- `curator-mcp`: rmcp (features `server`, `macros`, `transport-io`; follow `../o2man/crates/mcp/Cargo.toml`), schemars, tokio
- Dev dependencies: assert_cmd, predicates, and rmcp (`client`) for MCP tests

**Spec:** `docs/superpowers/specs/2026-12-15-curator-cargo-registry-design.md`, sections "CLI (`curator`)" and "MCP server (`curator-mcp`)". **Prerequisite:** Plan 1 is complete.

## Global Constraints

- Everything in Plan 1's Global Constraints applies.
- Client configuration file: `~/.config/curator/config.toml`, resolved through `directories::ProjectDirs::from("", "", "curator")`. It holds the keys `url` and `token`.
- Environment variables `CURATOR_URL` and `CURATOR_TOKEN` override the file. The `--url` and `--token` flags override both.
- Every list or show command prints a human-readable table by default. With `--json`, it prints the DTO JSON exactly as the API returns it.
- MCP tools are read-only by default. Write tools are registered only when the server starts with `--allow-writes`.

## Review Focus

1. **Server unreachable or wrong URL.** The CLI exits with code 1 and prints `error: cannot reach curator at <url>: <cause>`, not a panic or a raw reqwest debug dump. Test: Task 2 (`unreachable_server_message`).
2. **Token missing or without admin scope.** The output says `error: unauthorized (run \`curator login\`)` for 401, or `error: token lacks admin scope` for 403. Test: Task 2 (`unauthorized_hint`, `forbidden_hint`).
3. **Server error body.** The server sends `{"errors":[{"detail":…}]}`. The detail text must reach the user verbatim, for example a 409 publish conflict or a 400 member validation error. Test: Task 1 (`api_error_detail_surfaced`).
4. **Typos in `virtual order` members.** The server returns 400, and the CLI shows the server's message without partially applying the change. Test: Task 2 (`virtual_order_unknown_member`).
5. **MCP write tools on a read-only server.** Calling a write tool on a server started without `--allow-writes` must fail with "unknown tool", because the tool must not be registered at all. Test: Task 4 (`write_tools_hidden_by_default`).

---

### Task 1: `curator-client`

**Files:**
- Create `crates/client/{Cargo.toml,src/lib.rs,src/error.rs}`.
- Add the crate to the workspace members.
- Test `crates/client/tests/client.rs`. Add `curator-server` as a dev-dependency.
- Move Plan 1's `crates/server/tests/common/mod.rs` spawn logic into a `pub mod testing` in `curator-server`, behind the cargo feature `testing`, so this crate's tests can reuse it. Update the server tests to use it.

**Interfaces:**
- Consumes `curator_core::api::*`.
- Produces `pub struct Client` with:
  - `Client::new(base: Url, token: Option<String>) -> Client`
  - `pub enum ClientError`:
    - `Unreachable { url: String, source: reqwest::Error }`
    - `Unauthorized`
    - `Forbidden`
    - `Api { status: u16, detail: String }`, where `detail` is all `errors[].detail` values joined with `"; "`, or the response body text if the body isn't that JSON shape
    - `Decode(String)`
  - One async method per admin route from Plan 1 Task 12, each returning `Result<T, ClientError>`:
    - `list_repos`, `get_repo(name)`, `create_repo(&CreateRepo)`, `update_repo(name, &UpdateRepo)`, `delete_repo(name)`, `set_members(name, &[String])`
    - `search_crates(q: Option<&str>, repo: Option<&str>, page, per_page) -> Page<CrateSummary>`
    - `crate_detail(repo, name)`, `set_yank_override(repo, name, vers, Option<bool>)`, `delete_version(repo, name, vers)`, `release_name(repo, name)`
    - `resolve(virtual_repo, name)`
    - `list_tokens`, `create_token(&CreateToken)`, `revoke_token(id)`
    - `get_settings`, `put_settings(&Settings)`
    - `stats`
    - `audit(page, per_page, action: Option<&str>)`
    - `me()`
  - `login(base: Url, username, password) -> Result<String /* session cookie value */>`
  - `Client::with_cookie(base, cookie)`, used by the CLI's `login` command to create an API token

- [ ] **Step 1: Write the failing tests.** The server is spawned with `curator_server::testing::spawn`.
  - `list_repos_returns_bootstrap_defaults`: the result contains `crates-io`, `private` and `rust`.
  - `set_members_roundtrip`
  - `resolve_unknown_crate`: returns `owner == None`. Spawn with a wiremock upstream that returns 404.
  - `api_error_detail_surfaced`: creating a repo with the duplicate name `private` returns `ClientError::Api { status: 409, detail }`, where `detail` contains `private`.
  - `unauthorized_without_token`: returns `ClientError::Unauthorized`.
  - `unreachable`: a client pointed at `http://127.0.0.1:9` returns `Unreachable`.
- [ ] **Step 2:** Run `cargo test -p curator-client`. Expected: FAIL.
- [ ] **Step 3:** Implement the client.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(client): typed admin API client`.

---

### Task 2: `curator` CLI

**Files:**
- Create `crates/cli/{Cargo.toml,src/main.rs,src/config.rs,src/output.rs,src/cmd/{mod.rs,login.rs,repo.rs,virtual_.rs,crate_.rs,resolve.rs,token.rs,stats.rs,audit.rs,setup.rs}}`.
- Test `crates/cli/tests/cli.rs` using `assert_cmd`. Each test spawns the server through the `testing` feature and sets `CURATOR_URL`, `CURATOR_TOKEN` and `HOME` to a temp directory.

**Commands** (clap derive; global flags `--url`, `--token`, `--json`):

| Command | Calls | Table columns |
|---|---|---|
| `login [--username admin]` | Prompts for the password (rpassword, or reads `CURATOR_PASSWORD`). Creates a token named `cli-<hostname>` with scope `admin` and writes the config file with mode 0600. | prints `logged in to <url>` |
| `status` | `me` + `stats` | url, user, repos, crates, versions, blob size (human readable), upstream ok/err |
| `repo list` / `repo show <name>` | `list_repos` / `get_repo` | name, kind, members, upstream / publish target |
| `repo create <name> --kind remote\|local\|virtual [--upstream URL] [--metadata-ttl SECS] [--negative-ttl SECS] [--no-mirror-yanks] [--members a,b] [--publish-target X]` | `create_repo`, then `set_members` when `--members` is given | — |
| `repo update <name> [same options]` | `update_repo` | — |
| `repo delete <name> [--yes]` | `delete_repo`. Without `--yes`, it refuses unless stdin is a TTY and the user confirms. | — |
| `virtual members <name>` | `get_repo` | position, member, kind. Prints the warning line `warning: remote "<r>" ranks above local "<l>"` whenever that is the case. |
| `virtual order <name> <member>...` | `set_members` | prints the new order and the same warning |
| `crate search [query] [--repo R] [--page N]` | `search_crates` | repo, name, latest, versions |
| `crate show <repo> <name>` | `crate_detail` | version, yanked (with `*` when overridden), cached, cksum (first 12 chars), fetched/published |
| `crate yank-override <repo> <name> <vers> --set true\|false\|clear` | `set_yank_override` | — |
| `crate delete-version <repo> <name> <vers> [--yes]` / `crate release-name <repo> <name> [--yes]` | as named | — |
| `resolve <virtual> <crate>` | `resolve` | member, kind, state; a header line `owner: <x>` or `fail-closed at <x>`; a note when `multiple_members_have_name` is true |
| `token list` / `token create <name> --scope read\|publish\|admin [--expires 30d]` / `token revoke <id>` | as named | id, name, scopes, last used, expires. `create` prints the token once. |
| `stats` | `stats` | as in `status` |
| `audit [--action A] [--page N]` | `audit` | at, actor, action, target |
| `setup <virtual> [--registry-name curator]` | `get_settings`, `get_repo` (the virtual repo must exist) | Prints the spec's `.cargo/config.toml` snippet with the real base URL (settings `public_url`, else `--url`), then `cargo login --registry <name> <token>`, then the note *"crates-io is replaced, so always pass `--registry <name>` to cargo publish/search; requires cargo ≥ 1.74"*. |

Exit codes: `0` on success and `1` on any error. Errors print as `error: <message>` on stderr, with the messages from Review Focus 1 and 2.

- [ ] **Step 1: Write the failing tests:**
  - `repo_list_table`: stdout contains `crates-io` and `virtual`.
  - `repo_list_json_parses`: stdout parses as `Vec<Repo>`.
  - `virtual_order_and_warning`: `virtual order rust crates-io private` prints `warning: remote "crates-io" ranks above local "private"`, and `virtual members rust` shows the new order.
  - `virtual_order_unknown_member`: `virtual order rust nope` exits 1, and stderr contains the server's detail. A following `virtual members rust` still shows `private, crates-io`.
  - `token_create_prints_token_once`: stdout matches `cur_[A-Za-z0-9]{40}`.
  - `setup_snippet`: the output contains `sparse+<base>/r/rust/index/`, `replace-with = "curator"` and `--registry`.
  - `unreachable_server_message`
  - `unauthorized_hint`: no token is set.
  - `forbidden_hint`: a read-scoped token is used.
  - `login_writes_config`: set `CURATOR_PASSWORD`. The config file exists with mode `0o600`, and `status` then works without `CURATOR_TOKEN`.
- [ ] **Step 2:** Run `cargo test -p curator-cli`. Expected: FAIL.
- [ ] **Step 3:** Implement the commands.
- [ ] **Step 4:** Run the tests again. Expected: PASS. Then run `just lint`. Expected: clean.
- [ ] **Step 5:** Commit with message `feat(cli): curator command-line client`.

---

### Task 3: `curator-mcp` read-only tools

**Files:**
- Create `crates/mcp/{Cargo.toml,src/main.rs,src/tools.rs}`.
- Test `crates/mcp/tests/mcp.rs`. Use an in-process rmcp client over a `tokio::io::duplex` transport, following `../o2man/crates/mcp/tests` if present.

**Interfaces:**
- Startup: `curator-mcp [--url] [--token] [--allow-writes]`. It reads the same config and environment variables as the CLI (`curator-cli` exposes `config::load()`; move that function into `curator-client` as `curator_client::config::load(url_flag, token_flag) -> Result<(Url, Option<String>)>` so both binaries share it).
- `pub struct CuratorMcp { client: Client, allow_writes: bool }`. It implements rmcp's `ServerHandler`. Server info: name `curator`, plus instructions text explaining what repositories, ownership and fail-closed mean (3–5 sentences, taken from the spec).
- Read tools. Each returns pretty JSON text of the DTO:
  - `list_repositories {}`
  - `get_repository {name}`
  - `search_crates {query?, repo?, page?}`
  - `crate_detail {repo, name}`
  - `resolve_crate {virtual_repo, crate_name}`: the description says it explains which member owns the name.
  - `stats {}`
  - `audit_log {action?, page?}`
- Errors are returned as tool errors (`is_error: true`) carrying the `ClientError` display text. The server must never panic.

- [ ] **Step 1: Write the failing tests:**
  - `lists_read_tools`: `tools/list` returns exactly those 7 names.
  - `list_repositories_returns_defaults`
  - `resolve_tool_reports_owner`: publish `demo` to `private` through the Plan 1 test helper, then the owner is `private`.
  - `tool_error_not_panic`: `get_repository {name:"nope"}` returns `is_error`.
- [ ] **Step 2:** Run `cargo test -p curator-mcp`. Expected: FAIL.
- [ ] **Step 3:** Implement the server and the read tools.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5:** Commit with message `feat(mcp): read-only curator MCP server`.

---

### Task 4: `curator-mcp` write tools

**Files:** Modify `crates/mcp/src/tools.rs` and `crates/mcp/tests/mcp.rs`.

**Interfaces:**
- Write tools, registered only when `allow_writes` is true. Use rmcp's dynamic tool router, or two routers merged at startup.
  - `set_virtual_members {virtual_repo, members: [string]}`. Its description warns that changing the order changes which repository supplies each crate.
  - `set_yank_override {repo, name, version, yanked: bool|null}`

- [ ] **Step 1: Write the failing tests:**
  - `write_tools_hidden_by_default`: `tools/list` has no `set_virtual_members`, and calling it fails.
  - `write_tools_available_with_flag`: `set_virtual_members` reorders the members, and a follow-up `get_repository` confirms the new order.
- [ ] **Step 2:** Run `cargo test -p curator-mcp`. Expected: FAIL.
- [ ] **Step 3:** Implement the write tools.
- [ ] **Step 4:** Run the tests again. Expected: PASS.
- [ ] **Step 5:** Add a README section "CLI and MCP": install with `cargo install --path crates/cli` and `cargo install --path crates/mcp`, plus a Claude Code `.mcp.json` example that runs `curator-mcp` with `CURATOR_URL` and `CURATOR_TOKEN` set.
- [ ] **Step 6:** Commit with message `feat(mcp): opt-in write tools`.
