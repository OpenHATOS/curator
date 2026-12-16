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
`crates-io`). It also creates the `admin` user.

The admin password comes from `admin_password` in the config file (or
`CURATOR_ADMIN_PASSWORD`). The example config sets it to `change-me`. If neither
is set, the server generates a password and logs it once on first start:

```
WARN curator_server::bootstrap: generated admin password: <password>
```

Sign in as `admin` with that password, for example
`POST /api/v1/auth/login`. The generated password is printed only when the
`admin` user is created, so save it then.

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
  in `web/e2e` against it. It needs `just db-up` and the Chromium browser from
  `npx playwright install chromium`.

Sign in as `admin`. The password is `admin_password` from the config file, or
`CURATOR_ADMIN_PASSWORD`, which takes precedence. If neither is set, the server
generates one and logs it on first start, as described above. The `admin` user
is created only once. Changing the setting later does not change an existing
admin user.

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

The MCP server's token is an admin token. Every tool calls the admin API, and a
read-scoped token cannot use it. So `--allow-writes` is the only write guard
the MCP server has: the token itself can still change things through the API.
Give the MCP server its own token, and revoke it when it is no longer needed.

## Public URL behind a TLS reverse proxy

When Curator runs behind a TLS reverse proxy, set `public_url` to the address
clients use, for example `https://registry.example.com/`. Set it in the config
file, or in the admin settings. It controls three things:

- the `dl` and `api` URLs in `config.json`, which cargo follows for downloads
  and the API;
- the login URL in the `WWW-Authenticate` challenge that cargo shows;
- the session cookie's `Secure` flag, which is set when the base URL starts
  with `https://`.

Without `public_url`, the base URL is built from the request's `Host` header
over `http://`. Cargo then gets plain HTTP URLs, and the session cookie is not
marked `Secure`, even when clients reach the server over HTTPS.

## Upstream outages

While the upstream is unreachable, Curator answers from its cache. A crate
whose last known upstream answer was "not found" is answered as not found for
as long as the outage lasts. The cached 404 is served instead of an error,
and it stays in effect until the upstream answers again. A crate that was never
cached gets a 503 instead.
