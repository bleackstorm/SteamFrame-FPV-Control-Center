#!/usr/bin/env bash
# SteamFrame FPV — Lanceur VR Natif (Mode Gaming SteamOS / OpenXR Direct sans fenêtre 2D)
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
cd "$DIR"

if [ -d "$HOME/.cargo/bin" ]; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi

# Nettoyer les chemins Steam Runtime de LD_LIBRARY_PATH (évite que steamrtarm64
# ne masque libavutil.so système et casse gst-libav / avdec_h264)
CLEAN_LD_PATH=""
IFS=':' read -ra _ld_entries <<< "${LD_LIBRARY_PATH:-}"
for _entry in "${_ld_entries[@]}"; do
    [ -z "$_entry" ] && continue
    case "$_entry" in
        *steamrt*|*steam-runtime*) continue ;;
    esac
    CLEAN_LD_PATH="${CLEAN_LD_PATH:+${CLEAN_LD_PATH}:}${_entry}"
done

# Bibliothèques locales éventuelles (sans ':' final qui ajouterait CWD à LD_LIBRARY_PATH)
mkdir -p "$HOME/.local/lib"
if [ ! -f "$HOME/.local/lib/libxkbcommon-x11.so" ]; then
    for candidate in \
        "/usr/lib/aarch64-linux-gnu/libxkbcommon-x11.so.0" \
        "/usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0" \
        "/usr/lib/libxkbcommon-x11.so.0" \
        "/usr/lib/libxkbcommon-x11.so"; do
        if [ -f "$candidate" ]; then
            ln -sf "$candidate" "$HOME/.local/lib/libxkbcommon-x11.so"
            break
        fi
    done
fi
if [ ! -e "/usr/lib/libopenxr_loader.so.1" ] && [ -f "/opt/steamvr/bin/linuxarm64/libopenxr_loader.so" ]; then
    ln -sf "/opt/steamvr/bin/linuxarm64/libopenxr_loader.so" "$HOME/.local/lib/libopenxr_loader.so.1"
fi
export LD_LIBRARY_PATH="$HOME/.local/lib${CLEAN_LD_PATH:+:$CLEAN_LD_PATH}"

# Registre GStreamer dédié pour éviter le cache blacklisté par steamrtarm64
mkdir -p "$HOME/.cache/gstreamer-1.0"
export GST_REGISTRY="$HOME/.cache/gstreamer-1.0/steamframe-fpv-registry.bin"

# Compiler en Release si le binaire n'est pas encore présent
if [ ! -f "$DIR/target/release/steamframe-fpv" ]; then
    echo "Compilation initiale de SteamFrame FPV en mode Release..."
    cargo build --release
fi

exec "$DIR/target/release/steamframe-fpv" --vr-only "$@"
