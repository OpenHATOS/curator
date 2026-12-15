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
