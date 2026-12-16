#!/usr/bin/env bash
# Browser smoke test: starts curator-server with the built web UI on a fresh
# database and runs the Playwright tests in web/ against it.
# Needs the dev database (`just db-up`) and a built UI in web/.output/public
# (`just build-ui`). `just web-e2e` does both.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

ADMIN_DB_URL="${DATABASE_URL:-postgres://curator:curator@localhost:54330/curator}"
E2E_DB_URL="${ADMIN_DB_URL%/*}/curator_web_e2e"
PORT=18090
BASE="http://127.0.0.1:$PORT"
GITHUB_STUB_PORT=18091
GITHUB_STUB_WEB_BASE="http://localhost:$GITHUB_STUB_PORT"
GITHUB_STUB_API_BASE="http://127.0.0.1:$GITHUB_STUB_PORT"
ADMIN_PASSWORD=e2e
STATIC_DIR="$ROOT/web/.output/public"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN="$TARGET_DIR/debug/curator-server"

if [[ ! -f "$STATIC_DIR/index.html" ]]; then
    echo "no UI build at $STATIC_DIR; run 'just build-ui' first" >&2
    exit 1
fi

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
STUB_PID=""
DB_CREATED=""

cleanup() {
    local status=$?
    if [[ -n "$SERVER_PID" ]]; then
        kill "$SERVER_PID" 2>/dev/null || true
        wait "$SERVER_PID" 2>/dev/null || true
    fi
    if [[ -n "$STUB_PID" ]]; then
        kill "$STUB_PID" 2>/dev/null || true
        wait "$STUB_PID" 2>/dev/null || true
    fi
    if [[ -n "$DB_CREATED" ]]; then
        sql "DROP DATABASE IF EXISTS curator_web_e2e WITH (FORCE)" || true
    fi
    if [[ $status -ne 0 ]]; then
        echo "web e2e failed; server log:" >&2
        cat "$WORK/server.log" >&2 2>/dev/null || true
        echo "github stub log:" >&2
        cat "$WORK/github-stub.log" >&2 2>/dev/null || true
    fi
    rm -rf "$WORK"
    exit $status
}
trap cleanup EXIT

step() { printf '\n== %s\n' "$*"; }

step "fresh database curator_web_e2e"
sql "DROP DATABASE IF EXISTS curator_web_e2e WITH (FORCE)"
sql "CREATE DATABASE curator_web_e2e"
DB_CREATED=1

step "build curator-server"
cargo build -p curator-server --quiet

step "start github stub on $GITHUB_STUB_WEB_BASE and $GITHUB_STUB_API_BASE"
STUB_READY="$WORK/github-stub.ready"
GITHUB_STUB_PORT="$GITHUB_STUB_PORT" \
GITHUB_STUB_READY_FILE="$STUB_READY" \
    node "$ROOT/web/e2e/github-stub.mjs" >"$WORK/github-stub.log" 2>&1 &
STUB_PID=$!

for _ in $(seq 1 50); do
    if ! kill -0 "$STUB_PID" 2>/dev/null; then
        wait "$STUB_PID" 2>/dev/null || true
        echo "github stub exited early" >&2
        exit 1
    fi
    if [[ -s "$STUB_READY" ]]; then
        break
    fi
    sleep 0.1
done
if ! kill -0 "$STUB_PID" 2>/dev/null; then
    wait "$STUB_PID" 2>/dev/null || true
    echo "github stub exited early" >&2
    exit 1
fi
if [[ ! -s "$STUB_READY" ]]; then
    echo "github stub did not become ready in time" >&2
    exit 1
fi
curl -fsS -D "$WORK/stub-web.headers" "$GITHUB_STUB_WEB_BASE/healthz" >/dev/null
curl -fsS -D "$WORK/stub-api.headers" "$GITHUB_STUB_API_BASE/healthz" >/dev/null
if ! grep -qi "^x-stub-pid: $STUB_PID" "$WORK/stub-web.headers" || ! grep -qi "^x-stub-pid: $STUB_PID" "$WORK/stub-api.headers"; then
    echo "github stub healthz did not come from child pid $STUB_PID" >&2
    exit 1
fi

step "start curator-server on $BASE with the web UI"
mkdir -p "$WORK/data"
CURATOR_DATABASE_URL="$E2E_DB_URL" \
CURATOR_LISTEN_ADDR="127.0.0.1:$PORT" \
CURATOR_PUBLIC_URL="$BASE" \
CURATOR_DATA_DIR="$WORK/data" \
CURATOR_ADMIN_PASSWORD="$ADMIN_PASSWORD" \
CURATOR_STATIC_DIR="$STATIC_DIR" \
CURATOR_GITHUB_CLIENT_ID="stub-client-id" \
CURATOR_GITHUB_CLIENT_SECRET="stub-client-secret" \
CURATOR_GITHUB_ORG="stub-org" \
CURATOR_GITHUB_WEB_URL="$GITHUB_STUB_WEB_BASE" \
CURATOR_GITHUB_API_URL="$GITHUB_STUB_API_BASE" \
    "$BIN" >"$WORK/server.log" 2>&1 &
SERVER_PID=$!

ensure_server_alive() {
    if ! kill -0 "$SERVER_PID" 2>/dev/null; then
        wait "$SERVER_PID" 2>/dev/null || true
        echo "curator-server exited early" >&2
        exit 1
    fi
}

ensure_server_alive
for _ in $(seq 1 100); do
    ensure_server_alive
    if curl -fsS "$BASE/readyz" >/dev/null 2>&1; then
        break
    fi
    sleep 0.2
done
ensure_server_alive
curl -fsS "$BASE/readyz" >/dev/null
ensure_server_alive

step "playwright smoke test"
(cd "$ROOT/web" && CURATOR_E2E_BASE="$BASE" CURATOR_E2E_GITHUB_WEB="$GITHUB_STUB_WEB_BASE" npx playwright test)

echo
echo "WEB E2E OK"
