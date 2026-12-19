#!/usr/bin/env bash
# Script de détection et configuration automatique de l'interface USB OTG / RNDIS
# sur votre PC Linux actuel ou sur le Steam Frame pour le VRX Radxa Zero 3W (Sphere Link).

set -euo pipefail

echo "=== Diagnostic USB du récepteur Eachine Sphere Link (Radxa Zero 3W) ==="

echo "[1/4] Vérification des périphériques USB branchés (lsusb)..."
lsusb | grep -iE "2207|0525|1d6b:0104|radxa|rockchip|gadget|rndis|ether|adb" || echo "  -> Info : Aucun identifiant USB Gadget Rockchip/RNDIS standard détecté dans lsusb."

# Détection automatique de l'interface réseau USB de la Radxa (usb*, enx*, enu*) en excluant
# le gadget USB interne du Steam Frame (ex. usb0 avec DEVTYPE=gadget).
# Passe 1 : priorité aux interfaces dont le périphérique USB correspond à un gadget Radxa/Linux
#           (1d6b:0104, 2207:*, 0525:*) ou au pilote cdc_ncm / cdc_ether / rndis_host.
# Passe 2 : repli sur la première interface usb*/enx*/enu* non-gadget.
DETECTED_IFACE=""
FALLBACK_IFACE=""
for candidate in $(ip -o link show | awk -F': ' '{print $2}' | grep -E '^(usb[0-9]+|enx[0-9a-fA-F]+|enu[0-9a-zA-Z]+)$' || true); do
    if grep -qx 'DEVTYPE=gadget' "/sys/class/net/${candidate}/uevent" 2>/dev/null; then
        echo "  -> Info : Interface interne ignorée (gadget USB local) : ${candidate}"
        continue
    fi
    [ -z "${FALLBACK_IFACE}" ] && FALLBACK_IFACE="${candidate}"

    dev_dir=$(readlink -f "/sys/class/net/${candidate}/device" 2>/dev/null || true)
    usb_dir=$(dirname "${dev_dir}" 2>/dev/null || true)
    vid=$(cat "${usb_dir}/idVendor" 2>/dev/null || true)
    pid=$(cat "${usb_dir}/idProduct" 2>/dev/null || true)
    drv=$(basename "$(readlink -f "/sys/class/net/${candidate}/device/driver" 2>/dev/null || true)" 2>/dev/null || true)

    if { [ "${vid}" = "1d6b" ] && [ "${pid}" = "0104" ]; } \
        || [ "${vid}" = "2207" ] \
        || [ "${vid}" = "0525" ]; then
        DETECTED_IFACE="${candidate}"
        break
    fi
    if [ -z "${DETECTED_IFACE}" ] && [[ "${drv}" =~ ^(cdc_ncm|cdc_ether|rndis_host)$ ]]; then
        DETECTED_IFACE="${candidate}"
    fi
done
DETECTED_IFACE="${DETECTED_IFACE:-${FALLBACK_IFACE}}"
USB_IFACE="${1:-${DETECTED_IFACE:-usb1}}"
HOST_USB_IP="${2:-192.168.1.10/24}"

if grep -qx 'DEVTYPE=gadget' "/sys/class/net/${USB_IFACE}/uevent" 2>/dev/null; then
    echo "ERREUR : '${USB_IFACE}' est le gadget USB interne du casque (DEVTYPE=gadget) et non la Radxa."
    echo "Branchez la Radxa Zero 3W en USB-C (mode hôte/OTG) ou précisez explicitement l'interface en argument."
    exit 1
fi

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

echo "[3/4] Attribution persistante de l'adresse IP ${HOST_USB_IP} sur ${USB_IFACE}..."
if command -v nmcli >/dev/null 2>&1 && nmcli -t -f RUNNING general 2>/dev/null | grep -qi "running"; then
    # Profil NetworkManager statique (évite que le timeout DHCP 45s ne coupe la Radxa)
    # match.driver couvre les MAC aléatoires générées par la Radxa à chaque redémarrage.
    nmcli connection delete "Radxa-VRX" >/dev/null 2>&1 || true
    nmcli connection add type ethernet con-name "Radxa-VRX" \
        match.driver "cdc_ether,cdc_ncm,rndis_host" \
        ipv4.method manual \
        ipv4.addresses "${HOST_USB_IP}" \
        ipv4.never-default yes \
        ipv6.method disabled \
        connection.autoconnect yes \
        connection.autoconnect-priority 100 >/dev/null
    nmcli connection up "Radxa-VRX" ifname "${USB_IFACE}" >/dev/null 2>&1 \
        || nmcli device connect "${USB_IFACE}" >/dev/null
    echo "  -> Profil NetworkManager 'Radxa-VRX' activé sur ${USB_IFACE} (${HOST_USB_IP}, sans DHCP)."
else
    sudo ip link set dev "${USB_IFACE}" up
    sudo ip addr flush dev "${USB_IFACE}"
    sudo ip addr add "${HOST_USB_IP}" dev "${USB_IFACE}"
fi

# Augmentation des tampons UDP si sudo non-interactif ou root disponible
if [ "$(id -u)" -eq 0 ]; then
    sysctl -w net.core.rmem_max=8388608 >/dev/null 2>&1 || true
    sysctl -w net.core.rmem_default=4194304 >/dev/null 2>&1 || true
elif sudo -n true 2>/dev/null; then
    sudo -n sysctl -w net.core.rmem_max=8388608 >/dev/null 2>&1 || true
    sudo -n sysctl -w net.core.rmem_default=4194304 >/dev/null 2>&1 || true
fi

echo "[4/4] Test de communication avec la Radxa Zero 3W (192.168.1.1)..."
if ping -c 1 -W 1 192.168.1.1 >/dev/null 2>&1; then
    echo "[+] SUCCÈS : La Radxa Zero 3W répond sur 192.168.1.1 via ${USB_IFACE} !"
else
    echo "[!] Interface ${USB_IFACE} active (${HOST_USB_IP}), mais 192.168.1.1 ne répond pas au ping."
fi
