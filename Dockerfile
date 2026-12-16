# syntax=docker/dockerfile:1

# Build the server. Bookworm matches the distroless cc-debian12 runtime below,
# so the binary's glibc requirement is satisfied.
FROM rust:1.100-slim-bookworm AS rust
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p curator-server

# Build the admin UI as a static SPA. Nothing from this stage runs in the
# image: the runtime only copies /dist.
FROM node:26-slim AS ui
WORKDIR /web
# The lockfile alone first, so the npm ci layer is reused until dependencies change.
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run generate && cp -r .output/public /dist

# Runtime image: the binary, the UI assets and nothing else.
FROM gcr.io/distroless/cc-debian12
COPY --from=rust /src/target/release/curator-server /app/curator-server
COPY --from=ui /dist /app/ui
ENV CURATOR_STATIC_DIR=/app/ui \
    CURATOR_DATA_DIR=/data \
    CURATOR_LISTEN_ADDR=0.0.0.0:8080
EXPOSE 8080
VOLUME /data
ENTRYPOINT ["/app/curator-server"]
