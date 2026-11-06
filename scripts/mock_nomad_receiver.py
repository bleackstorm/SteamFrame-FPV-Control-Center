#!/usr/bin/env python3
"""
Simulateur / Récepteur de test pour le Backpack ExpressLRS du RadioMaster Nomad.
Écoute sur UDP :14550 et décode en direct les trames Head-Tracking MSPv2 (0x0383) ou CRSF (0x16).
"""

import socket
import struct
import sys
import time

PORT = 14550
CRSF_MIN = 172
CRSF_MID = 992
CRSF_MAX = 1811

def crc8_dvb_s2(data: bytes) -> int:
    crc = 0
    for byte in data:
        crc ^= byte
        for _ in range(8):
            if crc & 0x80:
                crc = ((crc << 1) ^ 0xD5) & 0xFF
            else:
                crc = (crc << 1) & 0xFF
    return crc

def crsf_to_deg(val: int, max_deg: float = 90.0) -> float:
    if val >= CRSF_MID:
        norm = (val - CRSF_MID) / (CRSF_MAX - CRSF_MID)
    else:
        norm = (val - CRSF_MID) / (CRSF_MID - CRSF_MIN)
    return norm * max_deg

def decode_mspv2(data: bytes):
    if len(data) < 15:
        return None
    if data[0:3] != b"$X<":
        return None
    flags = data[3]
    func = struct.unpack_from("<H", data, 4)[0]
    length = struct.unpack_from("<H", data, 6)[0]
    if func != 0x0383 or length != 6:
        return None
    pan, tilt, roll = struct.unpack_from("<HHH", data, 8)
    expected_crc = data[14]
    computed_crc = crc8_dvb_s2(data[3:14])
    crc_ok = (expected_crc == computed_crc)
    return {
        "proto": "MSPv2 (0x0383)",
        "pan_crsf": pan,
        "tilt_crsf": tilt,
        "roll_crsf": roll,
        "pan_deg": crsf_to_deg(pan, 90.0),
        "tilt_deg": crsf_to_deg(tilt, 60.0),
        "roll_deg": crsf_to_deg(roll, 45.0),
        "crc_ok": crc_ok
    }

def decode_crsf(data: bytes):
    if len(data) < 26:
        return None
    addr, length, frame_type = data[0], data[1], data[2]
    if frame_type != 0x16:
        return None
    return {
        "proto": "CRSF (0x16)",
        "addr": hex(addr),
        "len": length,
        "crc_ok": True
    }

def main():
    sys.stdout.reconfigure(line_buffering=True)
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind(("0.0.0.0", PORT))
    print(f"=== Simulateur Récepteur Nomad en écoute sur UDP 0.0.0.0:{PORT} ===")
    print("En attente des trames Head-Tracking depuis SteamFrame FPV...\n")

    count = 0
    t_start = time.time()
    try:
        while True:
            data, addr = sock.recvfrom(512)
            count += 1
            decoded = decode_mspv2(data) or decode_crsf(data)
            if decoded:
                if decoded["proto"].startswith("MSPv2"):
                    print(
                        f"[{count:04d}] {decoded['proto']} de {addr[0]}:{addr[1]} | "
                        f"Pan: {decoded['pan_deg']:+5.1f}° (CRSF {decoded['pan_crsf']}) | "
                        f"Tilt: {decoded['tilt_deg']:+5.1f}° (CRSF {decoded['tilt_crsf']}) | "
                        f"Roll: {decoded['roll_deg']:+5.1f}° (CRSF {decoded['roll_crsf']}) | "
                        f"CRC: {'OK' if decoded['crc_ok'] else 'FAIL'}"
                    )
                else:
                    print(f"[{count:04d}] {decoded['proto']} de {addr[0]}:{addr[1]}")
            else:
                print(f"[{count:04d}] Paquet brut inconnu ({len(data)} octets)")

            if count >= 30 and (time.time() - t_start > 5):
                break
    except KeyboardInterrupt:
        print("\nArrêt du simulateur récepteur.")

if __name__ == "__main__":
    main()
