#!/usr/bin/env bash
# Déploie et active un serveur DHCPv4 autonome (Python 3 stdlib, zéro paquet apt)
# sur l'interface usb0 (192.168.1.1 -> bail 192.168.1.10/24 sans passerelle ni DNS)
# de la Radxa Zero 3W pour le plug-and-play sur Galaxy Tab S8 Ultra (Android)
# et Steam Frame (SteamOS / Linux).
#
# Usage : ./scripts/setup_radxa_dhcp_usb0.sh [radxa@192.168.1.1]

set -euo pipefail

RADXA_HOST="${1:-radxa@192.168.1.1}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "=== Déploiement du serveur DHCP autonome usb0 sur ${RADXA_HOST} ==="

scp "${SCRIPT_DIR}/radxa_usb0_dhcp.py" "${RADXA_HOST}:/tmp/radxa_usb0_dhcp.py"

ssh "${RADXA_HOST}" bash -s << 'EOF'
set -euo pipefail

SUDO=""
if [ "$(id -u)" -ne 0 ]; then
  SUDO="sudo"
fi

${SUDO} mv /tmp/radxa_usb0_dhcp.py /usr/local/bin/radxa_usb0_dhcp.py
${SUDO} chmod +x /usr/local/bin/radxa_usb0_dhcp.py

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
${SUDO} systemctl enable steamframe-usb0-dhcp.service
${SUDO} systemctl restart steamframe-usb0-dhcp.service
${SUDO} systemctl status --no-pager steamframe-usb0-dhcp.service || true
EOF

echo "[+] Serveur DHCP autonome usb0 actif sur ${RADXA_HOST} (192.168.1.10/24, sans passerelle ni DNS) !"
