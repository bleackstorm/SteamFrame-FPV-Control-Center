#!/usr/bin/env python3
"""
Pont série <-> UDP bidirectionnel pour Radxa Zero 3W (Tout-en-un SteamFrame FPV).
Relie la Waveshare RP2350 (g29_crsf) au casque Steam Frame (192.168.1.10:14552)
via l'interface USB Gadget RNDIS (usb0) sans aucune dépendance externe (stdlib seule).
"""

import glob
import os
import select
import socket
import sys
import termios
import time
from typing import Optional

BAUD_RATE = termios.B460800
BIND_IP = os.environ.get("STEAMFRAME_BIND_IP", "192.168.1.1")
CASQUE_IP = os.environ.get("STEAMFRAME_CASQUE_IP", "192.168.1.10")
UDP_PORT = int(os.environ.get("STEAMFRAME_G29_PORT", "14552"))
SERIAL_CANDIDATES = (
    "/dev/ttyACM0",
    "/dev/ttyACM1",
    "/dev/ttyS4",
    "/dev/ttyS5",
    "/dev/ttyS3",
    "/dev/ttyS9",
    "/dev/ttyS0",
    "/dev/ttyAMA0",
)


def open_serial(dev_path: str) -> int:
    fd = os.open(dev_path, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
    attrs = termios.tcgetattr(fd)
    # Mode raw 8N1 sans contrôle de flux
    attrs[0] = 0  # iflag
    attrs[1] = 0  # oflag
    attrs[2] = termios.CS8 | termios.CREAD | termios.CLOCAL  # cflag
    attrs[3] = 0  # lflag
    attrs[4] = BAUD_RATE
    attrs[5] = BAUD_RATE
    attrs[6][termios.VMIN] = 0
    attrs[6][termios.VTIME] = 0
    termios.tcsetattr(fd, termios.TCSANOW, attrs)
    return fd


def find_serial_device() -> Optional[str]:
    forced = os.environ.get("G29_SERIAL_DEV")
    if forced and os.path.exists(forced):
        return forced
    for pattern in SERIAL_CANDIDATES:
        for path in sorted(glob.glob(pattern)):
            if os.path.exists(path):
                return path
    return None


def main() -> None:
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    try:
        sock.bind((BIND_IP, UDP_PORT))
        bound_ip = BIND_IP
    except OSError as exc:
        print(
            f"[radxa_g29_relay] Bind {BIND_IP}:{UDP_PORT} impossible ({exc}), fallback 0.0.0.0",
            file=sys.stderr,
            flush=True,
        )
        sock.bind(("0.0.0.0", UDP_PORT))
        bound_ip = "0.0.0.0"
    sock.setblocking(False)
    print(
        f"[radxa_g29_relay] UDP {bound_ip}:{UDP_PORT} <-> {CASQUE_IP}:{UDP_PORT} (filtre IP actif)",
        flush=True,
    )

    serial_fd: Optional[int] = None
    serial_buf = bytearray()
    last_casque_addr = (CASQUE_IP, UDP_PORT)

    while True:
        if serial_fd is None:
            dev = find_serial_device()
            if dev is not None:
                try:
                    serial_fd = open_serial(dev)
                    serial_buf.clear()
                    print(f"[radxa_g29_relay] Connecté à la RP2350 sur {dev}", flush=True)
                except OSError as exc:
                    print(f"[radxa_g29_relay] Erreur ouverture {dev}: {exc}", file=sys.stderr, flush=True)
                    serial_fd = None
                    time.sleep(1.0)
                    continue
            else:
                time.sleep(0.5)
                continue

        rlist = [sock.fileno(), serial_fd]
        try:
            readable, _, _ = select.select(rlist, [], [], 0.25)
        except (OSError, ValueError):
            try:
                os.close(serial_fd)
            except OSError:
                pass
            serial_fd = None
            continue

        if sock.fileno() in readable:
            try:
                data, addr = sock.recvfrom(512)
                if addr[0] not in (CASQUE_IP, "127.0.0.1"):
                    continue
                last_casque_addr = (addr[0], UDP_PORT)
                if data:
                    os.write(serial_fd, data)
            except OSError:
                try:
                    os.close(serial_fd)
                except OSError:
                    pass
                serial_fd = None
                continue

        if serial_fd in readable:
            try:
                chunk = os.read(serial_fd, 512)
                if not chunk:
                    raise OSError("EOF série")
                serial_buf.extend(chunk)
                while b"\n" in serial_buf:
                    nl_idx = serial_buf.index(b"\n")
                    line = bytes(serial_buf[: nl_idx + 1]).strip()
                    del serial_buf[: nl_idx + 1]
                    if line.startswith((b"$G29", b"$CRSF")):
                        sock.sendto(line + b"\n", last_casque_addr)
            except OSError:
                try:
                    os.close(serial_fd)
                except OSError:
                    pass
                serial_fd = None
                print("[radxa_g29_relay] Liaison RP2350 perdue, attente reconnexion...", flush=True)


if __name__ == "__main__":
    main()
