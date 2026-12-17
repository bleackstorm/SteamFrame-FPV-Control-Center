#!/usr/bin/env bash
# Déploie sur une Radxa Zero 3W sous OpenIPC sbc-groundstations (Buildroot) :
#   1. Le binaire overlay Device Tree `/usr/local/lib/rk3568-uart9-m1.dtbo`
#      (active /dev/ttyS9 sur Pin 21 TX / Pin 24 RX via ConfigFS sans toucher au squashfs)
#   2. Le relais `/usr/local/bin/radxa_g29_relay.py`
#   3. Le script d'init `/etc/init.d/S95g29_relay` qui charge l'overlay au boot puis lance le relais.
#
# Usage : ./scripts/setup_radxa_openipc_uart9.sh [root@192.168.1.1]

set -euo pipefail

RADXA_HOST="${1:-root@192.168.1.1}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

echo "=== Déploiement UART9_M1 (ConfigFS) + relais RP2350 sur ${RADXA_HOST} (OpenIPC Buildroot) ==="

scp "${SCRIPT_DIR}/radxa_g29_relay.py" "${RADXA_HOST}:/usr/local/bin/radxa_g29_relay.py"

ssh "${RADXA_HOST}" bash -s << 'REMOTE'
set -euo pipefail
chmod +x /usr/local/bin/radxa_g29_relay.py

# 1. Générer /usr/local/lib/rk3568-uart9-m1.dtbo (sans dépendance dtc)
python3 - << 'PY'
import os, struct

def align4(b: bytes) -> bytes:
    rem = len(b) & 3
    return b if rem == 0 else b + b'\x00' * (4 - rem)

class FdtBuilder:
    def __init__(self):
        self.struct_buf = bytearray()
        self.strings_buf = bytearray()
        self.str_map = {}

    def add_str(self, s: str) -> int:
        if s not in self.str_map:
            self.str_map[s] = len(self.strings_buf)
            self.strings_buf.extend(s.encode('ascii') + b'\x00')
        return self.str_map[s]

    def begin_node(self, name: str):
        self.struct_buf.extend(struct.pack('>I', 1))
        self.struct_buf.extend(align4(name.encode('ascii') + b'\x00'))

    def end_node(self):
        self.struct_buf.extend(struct.pack('>I', 2))

    def prop(self, name: str, val: bytes):
        noff = self.add_str(name)
        self.struct_buf.extend(struct.pack('>III', 3, len(val), noff))
        self.struct_buf.extend(align4(val))

    def build(self) -> bytes:
        self.struct_buf.extend(struct.pack('>I', 9))
        rsv = b'\x00' * 16
        off_rsv = 40
        off_struct = off_rsv + len(rsv)
        off_strings = off_struct + len(self.struct_buf)
        totalsize = off_strings + len(self.strings_buf)
        hdr = struct.pack(
            '>10I',
            0xd00dfeed, totalsize, off_struct, off_strings, off_rsv,
            17, 16, 0, len(self.strings_buf), len(self.struct_buf)
        )
        return hdr + rsv + bytes(self.struct_buf) + bytes(self.strings_buf)

fb = FdtBuilder()
fb.begin_node('')
fb.begin_node('fragment@0')
fb.prop('target', b'\xff\xff\xff\xff')
fb.begin_node('__overlay__')
fb.prop('status', b'okay\x00')
fb.prop('pinctrl-names', b'default\x00')
fb.prop('pinctrl-0', b'\xff\xff\xff\xff')
fb.end_node()
fb.end_node()
fb.begin_node('__fixups__')
fb.prop('uart9', b'/fragment@0:target:0\x00')
fb.prop('uart9m1_xfer', b'/fragment@0/__overlay__:pinctrl-0:0\x00')
fb.end_node()
fb.end_node()

os.makedirs('/usr/local/lib', exist_ok=True)
with open('/usr/local/lib/rk3568-uart9-m1.dtbo', 'wb') as f:
    f.write(fb.build())
PY

# 2. Installer le script d'init S95g29_relay avec chargement auto de l'overlay au boot
cat << 'EOF' > /etc/init.d/S95g29_relay
#!/bin/sh
PIDFILE=/var/run/radxa_g29_relay.pid
DAEMON=/usr/bin/python3
ARGS="/usr/local/bin/radxa_g29_relay.py"
UART9_DTBO=/usr/local/lib/rk3568-uart9-m1.dtbo
OVERLAY_DIR=/sys/kernel/config/device-tree/overlays/uart9_m1

load_uart9_overlay() {
  if [ ! -e /dev/ttyS9 ] && [ -f "$UART9_DTBO" ]; then
    if [ ! -d /sys/kernel/config/device-tree/overlays ]; then
      mount -t configfs none /sys/kernel/config 2>/dev/null || true
    fi
    if [ -d /sys/kernel/config/device-tree/overlays ]; then
      mkdir -p "$OVERLAY_DIR" 2>/dev/null || true
      cat "$UART9_DTBO" > "$OVERLAY_DIR/dtbo" 2>/dev/null || true
      sleep 0.2
    fi
  fi
}

case "$1" in
  start)
    load_uart9_overlay
    printf "Starting radxa_g29_relay: "
    start-stop-daemon -S -b -m -p "$PIDFILE" -x "$DAEMON" -- $ARGS
    [ $? = 0 ] && echo "OK" || echo "FAIL"
    ;;
  stop)
    printf "Stopping radxa_g29_relay: "
    start-stop-daemon -K -q -p "$PIDFILE"
    rm -f "$PIDFILE"
    echo "OK"
    ;;
  restart)
    $0 stop
    sleep 1
    $0 start
    ;;
  *)
    echo "Usage: $0 {start|stop|restart}"
    exit 1
    ;;
esac
exit 0
EOF
chmod 755 /etc/init.d/S95g29_relay
/etc/init.d/S95g29_relay restart
sync
ls -la /dev/ttyS9
REMOTE

echo "[+] Overlay UART9_M1 (/dev/ttyS9) + relais RP2350 actifs sur ${RADXA_HOST}:14552 !"
