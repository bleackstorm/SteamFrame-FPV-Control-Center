#!/usr/bin/env bash
# Script de détection et configuration automatique de l'interface USB OTG / RNDIS
# sur votre PC Linux actuel ou sur le Steam Frame pour le VRX Radxa Zero 3W (Sphere Link).

set -euo pipefail

echo "=== Diagnostic USB du récepteur Eachine Sphere Link (Radxa Zero 3W) ==="

echo "[1/4] Vérification des périphériques USB branchés (lsusb)..."
lsusb | grep -iE "2207|0525|1d6b:0104|radxa|rockchip|gadget|rndis|ether|adb" || echo "  -> Info : Aucun identifiant USB Gadget Rockchip/RNDIS standard détecté dans lsusb."

# Détection automatique de l'interface réseau USB (usb0 ou enx...)
DETECTED_IFACE=$(ip -o link show | awk -F': ' '{print $2}' | grep -E '^(usb[0-9]+|enx[0-9a-fA-F]+)$' | head -n 1 || true)
USB_IFACE="${1:-${DETECTED_IFACE:-usb0}}"
HOST_USB_IP="${2:-192.168.1.10/24}"

echo "[2/4] Interface réseau USB cible : ${USB_IFACE}"
if ! ip link show "${USB_IFACE}" >/dev/null 2>&1; then
    echo "ERREUR : L'interface réseau '${USB_IFACE}' n'existe pas encore sur votre PC."
    echo "Causes possibles :"
    echo "  1. Le câble USB-C utilisé est un câble de charge uniquement (sans fils de données D+/D-)."
    echo "  2. L'image d'usine 'runcam_wifilink_sdcard.img' sur la carte SD de la Radxa Zero 3W"
    echo "     sort la vidéo uniquement sur le port Mini-HDMI par défaut."
    echo "  -> Solution : Insérez la carte MicroSD 32 Go de la Radxa dans votre PC et lancez :"
    echo "     sudo ./scripts/enable_radxa_sdcard_usb_rtp.sh /chemin/vers/partition_rootfs_sdcard"
    exit 1
fi

echo "[3/4] Attribution de l'adresse IP ${HOST_USB_IP} sur ${USB_IFACE}..."
sudo ip link set dev "${USB_IFACE}" up
sudo ip addr flush dev "${USB_IFACE}"
sudo ip addr add "${HOST_USB_IP}" dev "${USB_IFACE}"

sudo sysctl -w net.core.rmem_max=8388608 >/dev/null
sudo sysctl -w net.core.rmem_default=4194304 >/dev/null

echo "[4/4] Test de communication avec la Radxa Zero 3W (192.168.1.1)..."
if ping -c 1 -W 1 192.168.1.1 >/dev/null 2>&1; then
    echo "[+] SUCCÈS : La Radxa Zero 3W répond sur 192.168.1.1 via ${USB_IFACE} !"
else
    echo "[!] Interface ${USB_IFACE} active (${HOST_USB_IP}), mais 192.168.1.1 ne répond pas au ping."
fi
