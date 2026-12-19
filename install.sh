#!/usr/bin/env bash
# Installation et intégration bureau / Mode Gaming de SteamFrame FPV
# Compatible avec les archives GitHub Releases précompilées (ARM64 / x86_64)
# ainsi qu'avec un dépôt compilé localement via Cargo.
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" >/dev/null 2>&1 && pwd)"
cd "$DIR"

GREEN='\033[0;32m'
BLUE='\033[0;34m'
YELLOW='\033[1;33m'
RED='\033[0;31m'
NC='\033[0m'

INSTALL_UDEV=false
for arg in "$@"; do
    case "$arg" in
        --udev) INSTALL_UDEV=true ;;
        -h|--help)
            echo "Usage: $0 [--udev]"
            echo "  Installe les raccourcis SteamFrame FPV (Bureau + Mode VR) dans"
            echo "  ~/.local/share/applications/ et ~/Desktop/ et vérifie les dépendances."
            echo "  --udev : installe aussi la règle udev Radxa RNDIS / Steam Controller (sudo requis)."
            exit 0
            ;;
        *)
            echo -e "${RED}Option inconnue : $arg${NC}" >&2
            exit 1
            ;;
    esac
done

echo -e "${BLUE}======================================================================${NC}"
echo -e "${BLUE}       Installation & Intégration SteamFrame FPV (SteamOS / Linux)    ${NC}"
echo -e "${BLUE}======================================================================${NC}"

# 1. Localiser le binaire (archive release précompilée en priorité, sinon build cargo local)
BIN=""
if [ -f "$DIR/steamframe-fpv" ]; then
    BIN="$DIR/steamframe-fpv"
    echo -e "${GREEN}✔ Binaire précompilé détecté :${NC} $BIN"
elif [ -f "$DIR/target/release/steamframe-fpv" ]; then
    BIN="$DIR/target/release/steamframe-fpv"
    echo -e "${GREEN}✔ Binaire Release local détecté :${NC} $BIN"
elif [ -f "$DIR/Cargo.toml" ]; then
    if [ -d "$HOME/.cargo/bin" ]; then
        export PATH="$HOME/.cargo/bin:$PATH"
    fi
    if ! command -v cargo >/dev/null 2>&1; then
        echo -e "${RED}✖ Binaire introuvable et 'cargo' n'est pas installé.${NC}" >&2
        echo "  Téléchargez une archive précompilée depuis GitHub Releases ou installez Rust." >&2
        exit 1
    fi
    echo -e "${YELLOW}Compilation du binaire Release...${NC}"
    cargo build --release
    BIN="$DIR/target/release/steamframe-fpv"
else
    echo -e "${RED}✖ Binaire 'steamframe-fpv' introuvable dans $DIR.${NC}" >&2
    echo "  Vérifiez que l'archive GitHub Release a été extraite complètement." >&2
    exit 1
fi

# 2. Droits d'exécution sur le binaire et les scripts
chmod +x "$BIN" "$DIR/launch.sh"
[ -f "$DIR/launch_vr.sh" ] && chmod +x "$DIR/launch_vr.sh"
if [ -d "$DIR/scripts" ]; then
    for sh_file in "$DIR/scripts/"*.sh; do
        [ -f "$sh_file" ] && chmod +x "$sh_file"
    done
fi

# 3. Vérification rapide des bibliothèques dynamiques et plugins GStreamer
MISSING_LIBS="$(ldd "$BIN" 2>/dev/null | awk '/not found/ {print $1}' || true)"
if [ -n "$MISSING_LIBS" ]; then
    echo -e "${YELLOW}⚠ Bibliothèques système manquantes détectées :${NC}"
    echo "$MISSING_LIBS" | sed 's/^/   - /'
    if grep -qiE 'steamos|arch' /etc/os-release 2>/dev/null; then
        echo "   Installez-les sur SteamOS / Arch avec :"
        echo "   sudo steamos-readonly disable && sudo pacman -Sy --needed gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav openxr vulkan-icd-loader libxkbcommon libxkbcommon-x11 wayland"
    else
        echo "   Installez-les sur Ubuntu / Debian avec :"
        echo "   sudo apt install -y gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-libav libxkbcommon0 libxkbcommon-x11-0 libwayland-client0"
    fi
else
    echo -e "${GREEN}✔ Toutes les bibliothèques dynamiques requises sont présentes.${NC}"
fi

# 4. Génération dynamique des lanceurs .desktop avec le chemin d'installation réel
DESKTOP_GUI="$DIR/steamframe-fpv.desktop"
cat <<EOF > "$DESKTOP_GUI"
[Desktop Entry]
Version=1.0
Type=Application
Name=SteamFrame FPV
GenericName=Station FPV & Centre de contrôle
Comment=Streaming vidéo ultra-faible latence et contrôle FPV pour Radxa Zero 3W et RadioMaster Nomad
Exec=$DIR/launch.sh
Path=$DIR
Icon=$DIR/assets/icon.png
Terminal=false
Categories=Video;AudioVideo;Utility;
StartupNotify=true
StartupWMClass=steamframe-fpv
EOF

DESKTOP_VR="$DIR/steamframe-fpv-vr.desktop"
cat <<EOF > "$DESKTOP_VR"
[Desktop Entry]
Version=1.0
Type=Application
Name=SteamFrame FPV (Mode VR)
GenericName=Cockpit VR Natif Steam Frame
Comment=Lancement direct en immersion OpenXR avec Menu Minimaliste VR (Mode Gaming SteamOS)
Exec=$DIR/launch_vr.sh
Path=$DIR
Icon=$DIR/assets/icon.png
Terminal=false
Categories=Game;Video;AudioVideo;
StartupNotify=false
StartupWMClass=steamframe-fpv-vr
EOF

# 5. Installation dans le menu Applications et sur le Bureau
mkdir -p "$HOME/.local/share/applications"
cp "$DESKTOP_GUI" "$HOME/.local/share/applications/steamframe-fpv.desktop"
cp "$DESKTOP_VR" "$HOME/.local/share/applications/steamframe-fpv-vr.desktop"

if [ -d "$HOME/Desktop" ]; then
    cp "$DESKTOP_GUI" "$HOME/Desktop/SteamFrame-FPV.desktop"
    cp "$DESKTOP_VR" "$HOME/Desktop/SteamFrame-FPV-VR.desktop"
    chmod +x "$HOME/Desktop/SteamFrame-FPV.desktop" "$HOME/Desktop/SteamFrame-FPV-VR.desktop"
fi

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$HOME/.local/share/applications" >/dev/null 2>&1 || true
fi

# 6. Règle udev optionnelle (USB RNDIS Radxa + HIDRAW Steam Controller)
if [ "$INSTALL_UDEV" = true ] && [ -f "$DIR/scripts/99-radxa-vrx-rndis.rules" ]; then
    echo -e "${BLUE}Installation de la règle udev (sudo requis)...${NC}"
    sudo cp "$DIR/scripts/99-radxa-vrx-rndis.rules" /etc/udev/rules.d/
    sudo udevadm control --reload-rules
    sudo udevadm trigger --subsystem-match=hidraw --subsystem-match=net || true
    echo -e "${GREEN}✔ Règle udev installée.${NC}"
fi

echo -e "${GREEN}✔ Raccourcis 'SteamFrame FPV' et 'SteamFrame FPV (Mode VR)' installés !${NC}"
echo ""
echo -e "${BLUE}--- Utilisation sur Steam Frame / SteamOS : ---${NC}"
echo -e "1. ${GREEN}En Mode Bureau (Desktop Mode) :${NC}"
echo "   Double-cliquez sur 'SteamFrame FPV' sur le Bureau (ou lancez ./launch.sh)."
echo ""
echo -e "2. ${GREEN}En Mode Jeu / VR Natif (Game Mode / OpenXR direct) :${NC}"
echo "   - Ouvrez Steam en Mode Bureau → Jeux → Ajouter un jeu non-Steam..."
echo "   - Cochez 'SteamFrame FPV (Mode VR)' (ou 'SteamFrame FPV') et validez."
echo "   - Revenez en Mode Jeu pour le lancer directement dans le casque !"
if [ "$INSTALL_UDEV" = false ] && [ -f "$DIR/scripts/99-radxa-vrx-rndis.rules" ]; then
    echo ""
    echo -e "${YELLOW}Astuce :${NC} lancez '$0 --udev' pour installer les règles udev (Radxa USB RNDIS & Steam Controller HIDRAW)."
fi
echo -e "${GREEN}======================================================================${NC}"
