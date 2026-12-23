#!/usr/bin/env bash
# Jednorázová instalace závislostí a sestavení na Ubuntu.
# Použití:  chmod +x setup-ubuntu.sh && ./setup-ubuntu.sh
set -euo pipefail

cd "$(dirname "$0")"

echo "Instaluji systémové závislosti (vyžaduje sudo)…"
sudo apt-get update
sudo apt-get install -y build-essential pkg-config curl ca-certificates

if ! command -v cargo >/dev/null 2>&1 && [ ! -x "$HOME/.cargo/bin/cargo" ]; then
    echo "Instaluji Rust toolchain přes rustup…"
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
fi

# shellcheck disable=SC1091
[ -f "$HOME/.cargo/env" ] && . "$HOME/.cargo/env"

echo "Sestavuji release verzi…"
cargo build --release

echo
echo "Hotovo. Server spustíš příkazem:"
echo "  ./start-ubuntu.sh"
echo "Dashboard pak běží na http://localhost:4242/dashboard"
echo "Admin klíč najdeš po prvním startu v config.toml (admin_key)."
