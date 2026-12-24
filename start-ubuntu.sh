#!/usr/bin/env bash
# Spouštěč Project Eden (Rust) pro Ubuntu / Linux.
# Použití:  chmod +x start-ubuntu.sh && ./start-ubuntu.sh
# Volitelně: LISTEN_PORT=4242 ./start-ubuntu.sh
set -euo pipefail

cd "$(dirname "$0")"

# Rust nainstalovaný přes rustup není vždy v PATH pro neinteraktivní shell.
if [ -f "$HOME/.cargo/env" ]; then
    # shellcheck disable=SC1091
    . "$HOME/.cargo/env"
fi

BIN=""
if [ -x "./project-eden-server" ]; then
    BIN="./project-eden-server"
elif [ -x "./target/release/project-eden-server" ]; then
    BIN="./target/release/project-eden-server"
elif [ -x "./project-eden" ]; then
    # Starý název binárky serveru.
    BIN="./project-eden"
elif [ -x "./target/release/project-eden" ]; then
    BIN="./target/release/project-eden"
elif [ -x "./gameserver-reborn" ]; then
    # Starý název binárky před přejmenováním na Project Eden.
    BIN="./gameserver-reborn"
else
    if ! command -v cargo >/dev/null 2>&1; then
        echo "Chybí Rust toolchain (cargo). Nainstaluj ho příkazem:" >&2
        echo "  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh" >&2
        echo "a pak skript spusť znovu. Případně použij ./setup-ubuntu.sh" >&2
        exit 1
    fi
    echo "Sestavuji release verzi (první build může chvíli trvat)…"
    cargo build --release
    BIN="./target/release/project-eden-server"
fi

echo "Spouštím Project Eden…"
echo "Dashboard: http://localhost:${LISTEN_PORT:-4242}/dashboard"
echo "Ukončení: Ctrl+C"
exec "$BIN" "$@"
