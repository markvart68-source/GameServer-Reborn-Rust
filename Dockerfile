# syntax=docker/dockerfile:1

# --- Build ---
FROM rust:1-slim AS builder
WORKDIR /build

# Závislosti pro build (prost-build používá vendored protoc,
# rusqlite má bundled SQLite – stačí C kompilátor).
RUN apt-get update \
    && apt-get install -y --no-install-recommends build-essential pkg-config \
    && rm -rf /var/lib/apt/lists/*

COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY proto ./proto
COPY templates ./templates
COPY assets ./assets
COPY configs ./configs
COPY directions ./directions

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked \
    && cp target/release/gameserver-reborn /usr/local/bin/gameserver-reborn

# --- Runtime ---
FROM debian:bookworm-slim
WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends curl ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home-dir /app --shell /usr/sbin/nologin gameserver

COPY --from=builder /usr/local/bin/gameserver-reborn ./gameserver-reborn
COPY configs ./configs
COPY directions ./directions
COPY dlc/README.txt ./dlc/README.txt
COPY config.example.toml ./config.example.toml

# Server zapisuje config.toml, data/, backups/, dlc/ a latest.log
# do pracovního adresáře – musí být zapisovatelný pro uživatele gameserver.
# V docker-compose se data/dlc/backups/config mountují z hostitele.
RUN mkdir -p data backups dlc \
    && chown -R gameserver:gameserver /app

USER gameserver
EXPOSE 4242
ENV LISTEN_PORT=4242

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${LISTEN_PORT}/health" || exit 1

ENTRYPOINT ["./gameserver-reborn"]
