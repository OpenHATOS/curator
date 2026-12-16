compose := env_var_or_default("COMPOSE", "podman compose")
export DATABASE_URL := "postgres://curator:curator@localhost:54330/curator"

db-up:
    {{compose}} up -d db

db-down:
    {{compose}} down

server:
    cargo run -p curator-server -- --config curator.example.toml

test:
    cargo test --workspace

lint:
    cargo fmt --check && cargo clippy --workspace --all-targets -- -D warnings

e2e:
    scripts/e2e.sh

image:
    podman build -t curator:dev .

web:
    cd web && npm run dev

build-ui:
    cd web && npm ci && npm run generate

gen-api:
    cd web && npm run gen:api

web-test:
    cd web && npm test

# Builds the UI, then runs the Playwright smoke test against a real server.
web-e2e: build-ui
    scripts/web-e2e.sh
