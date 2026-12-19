#!/usr/bin/env bash
# SteamFrame FPV Launcher
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
cd "$DIR"

# S'assurer que cargo est dans PATH même sous session non-login (SteamOS / raccourci bureau)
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

# Vérifier les dépendances locales de linkage (libxkbcommon-x11 + fallback libopenxr_loader SteamVR)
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
if [ ! -e "/usr/lib/libopenxr_loader.so.1" ] \
    && [ ! -e "/usr/lib/aarch64-linux-gnu/libopenxr_loader.so.1" ] \
    && [ ! -e "/usr/lib/x86_64-linux-gnu/libopenxr_loader.so.1" ] \
    && [ -f "/opt/steamvr/bin/linuxarm64/libopenxr_loader.so" ]; then
    ln -sf "/opt/steamvr/bin/linuxarm64/libopenxr_loader.so" "$HOME/.local/lib/libopenxr_loader.so.1"
fi
export LD_LIBRARY_PATH="$HOME/.local/lib${CLEAN_LD_PATH:+:$CLEAN_LD_PATH}"

# En Mode Bureau imbriqué sur Steam Frame (Plasma/KWin lancé sous Gamescope),
# ENABLE_GAMESCOPE_WSI=1 hérité de Gamescope provoque une erreur Vulkan
# CreateSwapchainKHR / QueuePresentKHR sur les fenêtres Wayland KWin (wayland-*).
if [ "${ENABLE_GAMESCOPE_WSI:-}" = "1" ] && [ -n "${WAYLAND_DISPLAY:-}" ]; then
    case "$WAYLAND_DISPLAY" in
        gamescope-*) ;;
        *) export ENABLE_GAMESCOPE_WSI=0 ;;
    esac
fi

# Registre GStreamer dédié pour éviter le cache blacklisté par steamrtarm64
mkdir -p "$HOME/.cache/gstreamer-1.0"
export GST_REGISTRY="$HOME/.cache/gstreamer-1.0/steamframe-fpv-registry.bin"

# Localiser le binaire release (installation précompilée à la racine en priorité, sinon build cargo local)
if [ -x "$DIR/steamframe-fpv" ]; then
    BIN="$DIR/steamframe-fpv"
else
    if [ ! -f "$DIR/target/release/steamframe-fpv" ]; then
        echo "Compilation initiale de SteamFrame FPV en mode Release..."
        cargo build --release
    fi
    BIN="$DIR/target/release/steamframe-fpv"
fi

exec "$BIN" "$@"
