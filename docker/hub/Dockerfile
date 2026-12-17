# Multi-arch (linux/amd64, linux/arm64) Dockerfile for CloudLink self-hosted Hub (P13a)
FROM rust:1.95-slim-bookworm AS builder

WORKDIR /src
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config ca-certificates && rm -rf /var/lib/apt/lists/*

COPY src-tauri/Cargo.toml src-tauri/Cargo.lock ./src-tauri/
COPY src-tauri/crates ./src-tauri/crates
COPY src-tauri/src ./src-tauri/src
COPY src-tauri/build.rs src-tauri/tauri.conf.json ./src-tauri/

RUN cargo build --release --locked --manifest-path src-tauri/Cargo.toml -p cloudlink-hub

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates openssh-client curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home /var/lib/cloudlink-hub --create-home --shell /usr/sbin/nologin cloudlink

COPY --from=builder /src/src-tauri/target/release/cloudlink-hub /usr/local/bin/cloudlink-hub

USER cloudlink
WORKDIR /var/lib/cloudlink-hub

ENV CLOUDLINK_HUB_LISTEN=0.0.0.0:8787 \
    CLOUDLINK_HUB_DATA_DIR=/var/lib/cloudlink-hub

VOLUME ["/var/lib/cloudlink-hub"]
EXPOSE 8787

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
  CMD curl -fsS http://127.0.0.1:8787/health || exit 1

ENTRYPOINT ["/usr/local/bin/cloudlink-hub"]
