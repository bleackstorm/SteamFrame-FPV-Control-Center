#!/usr/bin/env bash
# Déploie et active le relais bidirectionnel RP2350 <-> UDP usb0 (:14552)
# sur la Radxa Zero 3W (192.168.1.1) pour le mode Tout-en-un 100% filaire.

set -euo pipefail

RADXA_HOST="${1:-root@192.168.1.1}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "=== Déploiement du relais Tout-en-un G29/CRSF sur ${RADXA_HOST} ==="

scp "${SCRIPT_DIR}/radxa_g29_relay.py" "${RADXA_HOST}:/usr/local/bin/radxa_g29_relay.py"

ssh "${RADXA_HOST}" bash -s << 'EOF'
set -euo pipefail
chmod +x /usr/local/bin/radxa_g29_relay.py

# Activer l'overlay UART9_M1 (/dev/ttyS9 : Pin 21 TX / Pin 24 RX) si disponible
if [ -f /boot/dtbo/rk3568-uart9-m1.dtbo.disabled ] && [ ! -f /boot/dtbo/rk3568-uart9-m1.dtbo ]; then
  cp /boot/dtbo/rk3568-uart9-m1.dtbo.disabled /boot/dtbo/rk3568-uart9-m1.dtbo
fi
if [ -f /boot/dtbo/rk3568-uart9-m1.dtbo ] && [ -f /boot/extlinux/extlinux.conf ]; then
  if ! grep -q "rk3568-uart9-m1.dtbo" /boot/extlinux/extlinux.conf; then
    cp /boot/extlinux/extlinux.conf /boot/extlinux/extlinux.conf.bak
    if grep -q "fdtoverlays" /boot/extlinux/extlinux.conf; then
      sed -i 's|fdtoverlays \(.*\)|fdtoverlays \1 /boot/dtbo/rk3568-uart9-m1.dtbo|' /boot/extlinux/extlinux.conf
      echo "[*] Overlay rk3568-uart9-m1.dtbo ajouté dans extlinux.conf (sauvegarde .bak créée, reboot requis)"
    else
      echo "[!] Aucune directive fdtoverlays trouvée dans /boot/extlinux/extlinux.conf — ajoutez rk3568-uart9-m1.dtbo manuellement."
    fi
  fi
fi

cat << 'UNIT' > /etc/systemd/system/steamframe-g29-relay.service
[Unit]
Description=SteamFrame FPV Unified G29/CRSF <-> USB0 UDP Relay
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
Type=simple
Environment=G29_SERIAL_DEV=/dev/ttyS9
ExecStart=/usr/bin/python3 /usr/local/bin/radxa_g29_relay.py
Restart=always
RestartSec=1

[Install]
WantedBy=multi-user.target
UNIT

systemctl daemon-reload
systemctl enable steamframe-g29-relay.service
systemctl restart steamframe-g29-relay.service
systemctl status --no-pager steamframe-g29-relay.service || true
EOF

echo "[+] Relais Tout-en-un installé et actif sur ${RADXA_HOST}:14552 !"
