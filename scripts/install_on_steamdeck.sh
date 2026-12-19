#!/usr/bin/env bash
# Wrapper rétrocompatible vers le script d'installation unifié à la racine.
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
exec "$DIR/install.sh" "$@"
