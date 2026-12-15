#!/usr/bin/env bash
# End-to-end test: drives stock cargo against a running curator-server.
# Needs the dev database (`just db-up`) and network access to crates.io,
# because the `itoa` dependency is fetched through the crates-io replacement.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

ADMIN_DB_URL="${DATABASE_URL:-postgres://curator:curator@localhost:54330/curator}"
E2E_DB_URL="${ADMIN_DB_URL%/*}/curator_e2e"
PORT=18080
BASE="http://127.0.0.1:$PORT"
ADMIN_PASSWORD=e2e
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN="$TARGET_DIR/debug/curator-server"

# Run SQL against the dev Postgres server (maintenance database `curator`).
sql() {
    if command -v psql >/dev/null 2>&1; then
        psql "$ADMIN_DB_URL" -v ON_ERROR_STOP=1 -qc "$1" >/dev/null
    else
        # COMPOSE is a command with arguments, so it is split on purpose. The
        # compose file lives in $ROOT, and the script may have changed directory.
        # shellcheck disable=SC2086
        (cd "$ROOT" && ${COMPOSE:-podman compose} exec -T db psql -U curator -d curator -v ON_ERROR_STOP=1 -qc "$1") >/dev/null
    fi
}

WORK="$(mktemp -d)"
SERVER_PID=""
DB_CREATED=""

cleanup() {
    local status=$?
    if [[ -n "$SERVER_PID" ]]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    if [[ -n "$DB_CREATED" ]]; then
        sql "DROP DATABASE IF EXISTS curator_e2e WITH (FORCE)" || true
    fi
    if [[ $status -ne 0 ]]; then
        echo "e2e failed; server log:" >&2
        cat "$WORK/server.log" >&2 2>/dev/null || true
    fi
    rm -rf "$WORK"
    exit $status
}
trap cleanup EXIT

step() { printf '\n== %s\n' "$*"; }

step "fresh database curator_e2e"
sql "DROP DATABASE IF EXISTS curator_e2e WITH (FORCE)"
sql "CREATE DATABASE curator_e2e"
DB_CREATED=1

step "build curator-server"
cargo build -p curator-server --quiet

step "start curator-server on $BASE"
mkdir -p "$WORK/data"
CURATOR_DATABASE_URL="$E2E_DB_URL" \
CURATOR_LISTEN_ADDR="127.0.0.1:$PORT" \
CURATOR_PUBLIC_URL="$BASE" \
CURATOR_DATA_DIR="$WORK/data" \
CURATOR_ADMIN_PASSWORD="$ADMIN_PASSWORD" \
    "$BIN" >"$WORK/server.log" 2>&1 &
SERVER_PID=$!

for _ in $(seq 1 100); do
    if curl -fsS "$BASE/readyz" >/dev/null 2>&1; then
        break
    fi
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        echo "curator-server exited early" >&2
        exit 1
    fi
    sleep 0.2
done
curl -fsS "$BASE/readyz" >/dev/null

step "admin login and API token"
curl -fsS -c "$WORK/cookies" -H 'content-type: application/json' \
    -d "{\"username\":\"admin\",\"password\":\"$ADMIN_PASSWORD\"}" \
    "$BASE/api/v1/auth/login" >/dev/null
TOKEN="$(curl -fsS -b "$WORK/cookies" -H 'content-type: application/json' \
    -d '{"name":"e2e","scopes":["admin"]}' \
    "$BASE/api/v1/admin/tokens" | jq -r '.token')"
[[ "$TOKEN" == cur_* ]] || { echo "no token issued" >&2; exit 1; }

step "cargo config and login"
export CARGO_HOME="$WORK/cargo-home"
mkdir -p "$CARGO_HOME"
cat >"$CARGO_HOME/config.toml" <<CFG
[registries.curator]
index = "sparse+$BASE/r/rust/index/"
credential-provider = ["cargo:token"]

[source.crates-io]
replace-with = "curator"
CFG
cargo login --registry curator "$TOKEN"

step "publish e2e-lib with a crates.io dependency"
cd "$WORK"
cargo new --quiet --lib e2e-lib
cd e2e-lib
cargo add --quiet itoa@1
cargo publish --registry curator --allow-dirty
cd "$WORK"

step "depend on e2e-lib with a plain version requirement"
cargo new --quiet e2e-app
cd e2e-app
cargo add --quiet e2e-lib@0.1
cargo build
cd "$WORK"

step "yank e2e-lib 0.1.0"
cd e2e-app
cargo yank --registry curator e2e-lib --version 0.1.0
cd "$WORK"

step "simulate upstream outage"
curl -fsS -b "$WORK/cookies" -X PATCH -H 'content-type: application/json' \
    -d '{"remote":{"upstream_index_url":"http://127.0.0.1:9/","metadata_ttl_secs":0,"negative_ttl_secs":0,"mirror_upstream_yanks":true}}' \
    "$BASE/api/v1/admin/repos/crates-io" >/dev/null
rm -rf "$CARGO_HOME/registry"
cd e2e-app
cargo fetch
cd "$WORK"

echo
echo "E2E OK"
