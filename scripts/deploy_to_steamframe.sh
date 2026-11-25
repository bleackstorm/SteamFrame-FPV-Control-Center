#!/usr/bin/env bash
# Script de déploiement automatique vers le casque Valve Steam Frame (SteamOS ARM64)
set -euo pipefail

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." >/dev/null 2>&1 && pwd)"
cd "$DIR"

TARGET_HOST="${1:-deck@192.168.1.10}"

echo "=== Déploiement de SteamFrame FPV vers le casque : ${TARGET_HOST} ==="

echo "[1/5] Vérification de la connexion SSH..."
if ! ssh -o ConnectTimeout=3 -o BatchMode=yes "${TARGET_HOST}" "echo 'Connexion SSH OK'" 2>/dev/null; then
    echo "ERREUR : Impossible de joindre ${TARGET_HOST} en SSH sans mot de passe."
    echo "Usage : $0 <utilisateur@ip_steam_frame>"
    echo "Assurez-vous d'avoir copié votre clé SSH : ssh-copy-id ${TARGET_HOST}"
    exit 1
fi

echo "[2/5] Préparation du paquet de déploiement..."
./scripts/build_steamframe_arm64.sh --package-only

echo "[3/5] Transfert des fichiers du projet sur le Steam Frame..."
ssh "${TARGET_HOST}" "mkdir -p ~/projects/steamframe_fpv"
scp dist/steamframe-fpv-deploy.tar.gz "${TARGET_HOST}:~/projects/steamframe_fpv/"
ssh "${TARGET_HOST}" "cd ~/projects/steamframe_fpv && tar -xzf steamframe-fpv-deploy.tar.gz && rm -f steamframe-fpv-deploy.tar.gz && chmod +x scripts/*.sh launch.sh launch_vr.sh"

echo "[4/5] Installation de la règle udev USB RNDIS & HIDRAW..."
scp scripts/99-radxa-vrx-rndis.rules "${TARGET_HOST}:/tmp/99-radxa-vrx-rndis.rules"
ssh -t "${TARGET_HOST}" "sudo cp /tmp/99-radxa-vrx-rndis.rules /etc/udev/rules.d/ && rm -f /tmp/99-radxa-vrx-rndis.rules && sudo udevadm control --reload-rules && sudo udevadm trigger --subsystem-match=hidraw --subsystem-match=net"

echo "[5/5] Compilation Release native ARM64 sur le casque..."
ssh "${TARGET_HOST}" "cd ~/projects/steamframe_fpv && ./scripts/build_steamframe_arm64.sh"

echo "=== DÉPLOIEMENT TERMINÉ AVEC SUCCÈS ==="
echo "Vous pouvez maintenant lancer l'application directement dans le casque ou en SSH :"
echo "  ssh -X ${TARGET_HOST} 'cd ~/projects/steamframe_fpv && ./launch.sh'"
