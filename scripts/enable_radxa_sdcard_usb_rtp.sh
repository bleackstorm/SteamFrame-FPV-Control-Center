#!/usr/bin/env bash
# Script à exécuter sur votre PC en insérant la carte MicroSD 32 Go du VRX Eachine Sphere Link
# (image runcam_wifilink_sdcard.img / OpenIPC sbc-groundstations).
# Il active le réseau USB OTG (RNDIS 192.168.1.1) sur la Radxa Zero 3W et redirige
# le flux vidéo RTP (port 5600) vers votre PC / Steam Frame (192.168.1.10:5600).

set -euo pipefail

SD_MOUNT="${1:-}"

if [[ -z "${SD_MOUNT}" || ! -d "${SD_MOUNT}/etc" ]]; then
    echo "Usage : sudo $0 /media/$USER/rootfs  (chemin où la carte MicroSD de la Radxa est montée)"
    exit 1
fi

echo "[*] Configuration de la carte MicroSD Radxa Zero 3W montée dans : ${SD_MOUNT}"

# 1. Script d'initialisation USB Gadget RNDIS + Redirection RTP au démarrage de la Radxa
INIT_SCRIPT="${SD_MOUNT}/etc/init.d/S98usb_steamframe"
cat << 'EOF' | sudo tee "${INIT_SCRIPT}" >/dev/null
#!/bin/sh
# Active le mode réseau USB OTG (RNDIS/ECM) sur le port USB-C de la Radxa Zero 3W
# et duplique/redirige le flux RTP WFB-ng vers le Steam Frame / PC (192.168.1.10:5600)

case "$1" in
  start)
    modprobe libcomposite 2>/dev/null || true
    modprobe g_ether host_addr=12:34:56:78:9a:bc dev_addr=12:34:56:78:9a:bd 2>/dev/null || true

    sleep 2
    if ip link show usb0 >/dev/null 2>&1; then
        ip link set usb0 up
        ip addr add 192.168.1.1/24 dev usb0 2>/dev/null || true
    fi

    # Redirection du flux RTP WFB-ng vers 192.168.1.10:5600 (PC / Steam Frame)
    if [ -f /etc/wifibroadcast.cfg ]; then
        sed -i 's|127.0.0.1:5600|192.168.1.10:5600|g' /etc/wifibroadcast.cfg
    fi
    ;;
  stop)
    ;;
esac
exit 0
EOF

sudo chmod +x "${INIT_SCRIPT}"
sync
echo "[+] Configuration terminée ! Remettez la carte MicroSD dans le VRX Eachine Sphere Link et branchez-le en USB-C."
