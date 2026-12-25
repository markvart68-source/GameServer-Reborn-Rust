# syntax=docker/dockerfile:1

# --- Build ---
# Obě fáze jsou záměrně pinované na stejný Debian release (trixie):
# nepinovaný rust:1-slim se posouvá s novými Debian releasy a binárka
# z něj pak v starším runtime spadne na chybějící verzi glibc
# (např. GLIBC_2.38 not found v bookwormu s glibc 2.36).
FROM rust:1-slim-trixie AS builder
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
# build.rs serveru vkládá donut ikonu (Windows exe) z launcher/assets
COPY launcher/assets/donut.ico.b64 ./launcher/assets/donut.ico.b64
COPY configs ./configs
COPY directions ./directions

RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked \
    && cp target/release/project-eden-server /usr/local/bin/project-eden-server

# --- Runtime ---
# Stejný Debian release jako builder (viz výše), jinak glibc mismatch.
FROM debian:trixie-slim
WORKDIR /app

RUN apt-get update \
    && apt-get install -y --no-install-recommends curl ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home-dir /app --shell /usr/sbin/nologin gameserver

COPY --from=builder /usr/local/bin/project-eden-server ./project-eden-server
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
# 8443 jen při zapnutém volitelném HTTPS (https_enabled).
EXPOSE 8443
ENV LISTEN_PORT=4242

HEALTHCHECK --interval=30s --timeout=5s --start-period=10s --retries=3 \
    CMD curl -fsS "http://127.0.0.1:${LISTEN_PORT}/health" || exit 1

ENTRYPOINT ["./project-eden-server"]
