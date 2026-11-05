#!/usr/bin/env bash
# SteamFrame FPV Launcher
set -e

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
cd "$DIR"

# Vérifier si le binaire release existe, sinon le compiler
if [ ! -f "$DIR/target/release/steamframe-fpv" ]; then
    echo "Compilation initiale de SteamFrame FPV en mode Release..."
    cargo build --release
fi

exec "$DIR/target/release/steamframe-fpv" "$@"
