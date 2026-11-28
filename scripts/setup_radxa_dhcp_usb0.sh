#!/usr/bin/env bash
# Déploie et active sur la Radxa Zero 3W :
#   1. Le gadget USB Ethernet CDC-ECM pur (`radxa_usb0_gadget.sh`, MAC globale 00:1a:11:f0:00:02
#      pour que Samsung/Android nomme l'interface `eth0`).
#   2. Le serveur DHCPv4 autonome Python 3 (`radxa_usb0_dhcp.py`, zéro paquet apt,
#      bail 192.168.1.10/24 sans passerelle ni DNS).
#
# Usage : ./scripts/setup_radxa_dhcp_usb0.sh [radxa@192.168.1.1]

set -euo pipefail

RADXA_HOST="${1:-radxa@192.168.1.1}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "=== Déploiement gadget CDC-ECM (eth0) + DHCP autonome usb0 sur ${RADXA_HOST} ==="

scp "${SCRIPT_DIR}/radxa_usb0_gadget.sh" "${RADXA_HOST}:/tmp/radxa_usb0_gadget.sh"
scp "${SCRIPT_DIR}/radxa_usb0_dhcp.py" "${RADXA_HOST}:/tmp/radxa_usb0_dhcp.py"

ssh "${RADXA_HOST}" bash -s << 'EOF'
set -euo pipefail

SUDO=""
if [ "$(id -u)" -ne 0 ]; then
  SUDO="sudo"
fi

${SUDO} mv /tmp/radxa_usb0_gadget.sh /usr/local/bin/radxa_usb0_gadget.sh
${SUDO} chmod +x /usr/local/bin/radxa_usb0_gadget.sh

${SUDO} mv /tmp/radxa_usb0_dhcp.py /usr/local/bin/radxa_usb0_dhcp.py
${SUDO} chmod +x /usr/local/bin/radxa_usb0_dhcp.py

# Retirer l'ancien gadget composite g_cdc pour laisser configfs CDC-ECM prendre le UDC
if [ -f /etc/modules ]; then
  ${SUDO} sed -i '/^g_cdc$/d' /etc/modules
fi

${SUDO} tee /etc/systemd/system/usb0-setup.service >/dev/null << 'UNIT'
[Unit]
Description=SteamFrame FPV USB0 Pure CDC-ECM Gadget & IP Setup
After=local-fs.target
Before=steamframe-usb0-dhcp.service

[Service]
Type=oneshot
ExecStart=/usr/local/bin/radxa_usb0_gadget.sh
ExecStart=/bin/sh -c 'sleep 1; ip link set usb0 up && ip addr replace 192.168.1.1/24 dev usb0; ip route replace default via 192.168.1.10 dev usb0 || true; mkdir -p /home/radxa/ruby/tmp; echo 192.168.1.10 > /home/radxa/ruby/tmp/usb_tethering'
RemainAfterExit=yes

[Install]
WantedBy=multi-user.target
UNIT

${SUDO} tee /etc/systemd/system/steamframe-usb0-dhcp.service >/dev/null << 'UNIT'
[Unit]
Description=SteamFrame FPV Autonomous DHCPv4 Server on usb0 (Android & SteamOS Plug-and-Play)
After=usb0-setup.service network.target
Wants=usb0-setup.service
StartLimitIntervalSec=0

[Service]
Type=simple
Environment=DHCP_IFACE=usb0
Environment=DHCP_SERVER_IP=192.168.1.1
Environment=DHCP_OFFER_IP=192.168.1.10
ExecStart=/usr/bin/python3 /usr/local/bin/radxa_usb0_dhcp.py
Restart=always
RestartSec=2

[Install]
WantedBy=multi-user.target
UNIT

${SUDO} systemctl daemon-reload
${SUDO} systemctl enable usb0-setup.service steamframe-usb0-dhcp.service
${SUDO} systemctl restart steamframe-usb0-dhcp.service
${SUDO} systemctl status --no-pager steamframe-usb0-dhcp.service || true
EOF

echo "[+] Gadget CDC-ECM (eth0) + DHCP autonome usb0 déployés sur ${RADXA_HOST} (reboot Radxa recommandé si migration depuis g_cdc) !"
