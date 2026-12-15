# syntax=docker/dockerfile:1

# Build the server. Bookworm matches the distroless cc-debian12 runtime below,
# so the binary's glibc requirement is satisfied.
FROM rust:1.100-slim-bookworm AS rust
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p curator-server

# Placeholder for the web UI build. It provides an empty /dist; the UI build
# replaces this stage.
FROM busybox:stable AS ui
RUN mkdir /dist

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
