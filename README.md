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
