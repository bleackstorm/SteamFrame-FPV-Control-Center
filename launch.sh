#!/usr/bin/env bash
# SteamFrame FPV Launcher
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
cd "$DIR"

# S'assurer que cargo est dans PATH même sous session non-login (SteamOS / raccourci bureau)
if [ -d "$HOME/.cargo/bin" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

# Vérifier les dépendances locales de linkage (libxkbcommon-x11)
mkdir -p "$HOME/.local/lib"
if [ ! -f "$HOME/.local/lib/libxkbcommon-x11.so" ]; then
    for candidate in \
        "/usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0" \
        "/usr/lib/aarch64-linux-gnu/libxkbcommon-x11.so.0" \
        "/usr/lib/libxkbcommon-x11.so.0" \
        "/usr/lib/libxkbcommon-x11.so"; do
        if [ -f "$candidate" ]; then
            ln -sf "$candidate" "$HOME/.local/lib/libxkbcommon-x11.so"
            break
        fi
    done
fi
export LD_LIBRARY_PATH="$HOME/.local/lib${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"

# Vérifier si le binaire release existe, sinon le compiler
if [ ! -f "$DIR/target/release/steamframe-fpv" ]; then
    echo "Compilation initiale de SteamFrame FPV en mode Release..."
    cargo build --release
fi

exec "$DIR/target/release/steamframe-fpv" "$@"
