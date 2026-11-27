#!/usr/bin/env python3
"""
Generates the KiCad 8/10 project and 2-layer Carrier Board PCB (.kicad_pro, .kicad_pcb)
for the SteamFrame FPV Custom Power Station (Approach A: 100% through-hole / module carrier).

Board size: 120.0 mm x 75.0 mm, 2 layers, recommended 2 oz copper (JLCPCB).
"""

import json
import uuid
from pathlib import Path

OUT_DIR = Path(__file__).resolve().parent


def uid() -> str:
    return str(uuid.uuid4())


def write_kicad_pro(path: Path) -> None:
    pro = {
        "board": {
            "3dviewports": [],
            "design_settings": {
                "defaults": {
                    "board_outline_line_width": 0.1,
                    "copper_line_width": 0.25,
                    "silk_line_width": 0.15,
                },
                "rules": {
                    "min_clearance": 0.25,
                    "min_track_width": 0.25,
                    "min_via_annular_width": 0.15,
                    "min_via_diameter": 0.6,
                },
            },
            "layer_presets": [],
        },
        "meta": {"filename": path.name, "version": 1},
        "net_settings": {
            "classes": [
                {
                    "clearance": 0.3,
                    "name": "Default",
                    "track_width": 0.3,
                    "via_diameter": 0.6,
                    "via_drill": 0.3,
                },
                {
                    "clearance": 0.4,
                    "name": "Power",
                    "track_width": 2.5,
                    "via_diameter": 1.2,
                    "via_drill": 0.6,
                },
            ],
            "netclass_assignments": {
                "+24V_IN": ["Power"],
                "+24V_FUSED": ["Power"],
                "+24V_SW": ["Power"],
                "+12V_VRX": ["Power"],
                "GND": ["Power"],
            },
        },
    }
    path.write_text(json.dumps(pro, indent=2) + "\n", encoding="utf-8")


def pad_th(num: str, x: float, y: float, size: float, drill: float, net_id: int, net_name: str, shape: str = "circle") -> str:
    return (
        f'    (pad "{num}" thru_hole {shape} (at {x:.2f} {y:.2f}) '
        f'(size {size:.2f} {size:.2f}) (drill {drill:.2f}) '
        f'(layers "*.Cu" "*.Mask") (net {net_id} "{net_name}") (uuid "{uid()}"))'
    )


def pad_npth(x: float, y: float, drill: float) -> str:
    return (
        f'    (pad "" np_thru_hole circle (at {x:.2f} {y:.2f}) '
        f'(size {drill:.2f} {drill:.2f}) (drill {drill:.2f}) '
        f'(layers "*.Cu" "*.Mask") (uuid "{uid()}"))'
    )


def fp_rect(x1: float, y1: float, x2: float, y2: float, layer: str = "F.SilkS", width: float = 0.15) -> str:
    return (
        f'    (fp_rect (start {x1:.2f} {y1:.2f}) (end {x2:.2f} {y2:.2f}) '
        f'(stroke (width {width:.2f}) (type solid)) (fill none) (layer "{layer}") (uuid "{uid()}"))'
    )


def footprint(
    name: str,
    ref: str,
    val: str,
    x: float,
    y: float,
    items: list[str],
    ref_offset: tuple[float, float] = (0.0, -5.0),
    rot: float = 0.0,
) -> str:
    body = "\n".join(items)
    rx, ry = ref_offset
    return f'''  (footprint "{name}"
    (layer "F.Cu")
    (uuid "{uid()}")
    (at {x:.2f} {y:.2f} {rot:.1f})
    (property "Reference" "{ref}" (at {rx:.2f} {ry:.2f}) (layer "F.SilkS") (uuid "{uid()}")
      (effects (font (size 1.0 1.0) (thickness 0.15)))
    )
    (property "Value" "{val}" (at 0 0) (layer "F.Fab") (uuid "{uid()}")
      (effects (font (size 1.0 1.0) (thickness 0.15)))
    )
{body}
  )'''


def segment(x1: float, y1: float, x2: float, y2: float, width: float, layer: str, net_id: int) -> str:
    return (
        f'  (segment (start {x1:.2f} {y1:.2f}) (end {x2:.2f} {y2:.2f}) '
        f'(width {width:.2f}) (layer "{layer}") (net {net_id}) (uuid "{uid()}"))'
    )


def gr_text(text: str, x: float, y: float, size: float = 1.2, layer: str = "F.SilkS") -> str:
    return (
        f'  (gr_text "{text}" (at {x:.2f} {y:.2f}) (layer "{layer}") (uuid "{uid()}")\n'
        f'    (effects (font (size {size:.2f} {size:.2f}) (thickness 0.18)))\n'
        f'  )'
    )


def write_kicad_pcb(path: Path) -> None:
    W, H = 120.0, 75.0

    nets = [
        (0, ""),
        (1, "GND"),
        (2, "+24V_IN"),
        (3, "+24V_FUSED"),
        (4, "+24V_SW"),
        (5, "+12V_VRX"),
        (6, "USB_DP"),
        (7, "USB_DM"),
        (8, "USB_CC1"),
        (9, "USB_CC2"),
        (10, "VBUS_IN"),
        (11, "VBUS_1K"),
        (12, "VBUS_OUT"),
    ]
    net_map = {name: idx for idx, name in nets}

    lines = [
        '(kicad_pcb',
        '  (version 20240108)',
        '  (generator "steamframe_power_station_gen")',
        '  (generator_version "1.1")',
        '  (general (thickness 1.6) (legacy_teardrops no))',
        '  (paper "A4")',
        '  (layers',
        '    (0 "F.Cu" signal)',
        '    (31 "B.Cu" signal)',
        '    (36 "B.SilkS" user "B.Silkscreen")',
        '    (37 "F.SilkS" user "F.Silkscreen")',
        '    (38 "B.Mask" user)',
        '    (39 "F.Mask" user)',
        '    (44 "Edge.Cuts" user)',
        '    (48 "B.Fab" user)',
        '    (49 "F.Fab" user)',
        '  )',
        '  (setup',
        '    (pad_to_mask_clearance 0.05)',
        '    (allow_soldermask_bridges_in_footprints no)',
        '    (pcbplotparams (layerselection 0x00010fc_ffffffff) (plot_on_all_layers_selection 0x0000000_00000000))',
        '  )',
    ]

    for idx, name in nets:
        lines.append(f'  (net {idx} "{name}")')

    # Board outline (Edge.Cuts): 120 x 75 mm
    lines.append(
        f'  (gr_rect (start 0 0) (end {W:.2f} {H:.2f}) '
        f'(stroke (width 0.15) (type solid)) (fill none) (layer "Edge.Cuts") (uuid "{uid()}"))'
    )

    # Silkscreen title & port annotations (carefully placed clear of all pads & rects)
    lines.extend([
        gr_text("STEAMFRAME FPV POWER STATION v1.1 (2oz Cu)", 60, 2.5, 1.2),
        gr_text("24V IN", 14.5, 11.5, 1.0),
        gr_text("12V VRX", 112, 31.5, 1.0),
        gr_text("PD1: NOMAD JR (9V)", 24, 58, 1.0),
        gr_text("PD2: STEAM FRAME", 62, 58, 1.0),
        gr_text("MOGOOD DATA", 94, 71.5, 1.0),
        gr_text("RADXA OTG", 111, 63.5, 1.0),
        gr_text("VBUS: OPEN=0V 2-3=1K 1-2=5V", 94, 37.5, 0.9),
    ])

    # 4x M3 Mounting Holes (5,5), (115,5), (5,70), (115,70)
    mh_offsets = [(0, 4.8), (0, 4.8), (0, -4.8), (0, -4.8)]
    for i, ((mx, my), roff) in enumerate(zip([(5, 5), (115, 5), (5, 70), (115, 70)], mh_offsets), start=1):
        lines.append(footprint(
            "MountingHole:M3_3.2mm", f"H{i}", "M3", mx, my,
            [pad_npth(0, 0, 3.2), fp_rect(-2.8, -2.8, 2.8, 2.8)],
            ref_offset=roff,
        ))

    # J1: XT60-M 24V Input (left edge, pads at (8,18) +24V_IN and (8,25.2) GND)
    lines.append(footprint(
        "Connector:XT60_Vertical", "J1", "XT60_24V_IN", 8, 21.6,
        [
            pad_th("1", 0, -3.6, 5.2, 3.4, net_map["+24V_IN"], "+24V_IN", "rect"),
            pad_th("2", 0, 3.6, 5.2, 3.4, net_map["GND"], "GND", "circle"),
            fp_rect(-4.5, -8.0, 4.5, 8.0),
        ],
        ref_offset=(0, 10.2),
    ))

    # F1: 10A Fuse Holder (x=20..34, y=18)
    lines.append(footprint(
        "Fuse:FuseHolder_10A", "F1", "10A", 27, 18,
        [
            pad_th("1", -7.0, 0, 3.6, 2.0, net_map["+24V_IN"], "+24V_IN"),
            pad_th("2", 7.0, 0, 3.6, 2.0, net_map["+24V_FUSED"], "+24V_FUSED"),
            fp_rect(-10.0, -3.8, 10.0, 3.8),
        ],
        ref_offset=(0, -5.6),
    ))

    # SW1: 2-pin 5.08mm Terminal Block for Panel Rocker Switch (10A+)
    # Pin 1 (+24V_FUSED) at (34.0, 28.0) directly below F1.2; Pin 2 (+24V_SW) at (39.08, 28.0)
    lines.append(footprint(
        "TerminalBlock:TB_2P_5.08mm", "SW1", "SWITCH_10A", 36.54, 28.0,
        [
            pad_th("1", -2.54, 0, 3.2, 1.5, net_map["+24V_FUSED"], "+24V_FUSED", "rect"),
            pad_th("2", 2.54, 0, 3.2, 1.5, net_map["+24V_SW"], "+24V_SW"),
            fp_rect(-5.5, -3.6, 5.5, 3.6),
        ],
        ref_offset=(-8.5, 0),
    ))

    # D1: TVS Diode P6KE30A (x=47, y=16..26)
    lines.append(footprint(
        "Diode_THT:DO-15_P10.16mm", "D1", "P6KE30A_TVS", 47, 21,
        [
            pad_th("1", 0, -5.0, 2.6, 1.2, net_map["+24V_SW"], "+24V_SW", "rect"),
            pad_th("2", 0, 5.0, 2.6, 1.2, net_map["GND"], "GND"),
            fp_rect(-2.2, -6.8, 2.2, 6.8),
        ],
        ref_offset=(0, -8.8),
    ))

    # C1: Bulk Electrolytic Cap 470uF 35V (x=54, y=18..23)
    lines.append(footprint(
        "Capacitor_THT:CP_Radial_D10_P5.0mm", "C1", "470uF_35V", 54, 20.5,
        [
            pad_th("1", 0, -2.5, 2.6, 1.1, net_map["+24V_SW"], "+24V_SW", "rect"),
            pad_th("2", 0, 2.5, 2.6, 1.1, net_map["GND"], "GND"),
            fp_rect(-4.2, -4.8, 4.2, 4.8),
        ],
        ref_offset=(0, -6.8),
    ))

    # U1: Buck 24V -> 12V 5A Module Carrier Footprint (48 x 24 mm, pads at corners)
    lines.append(footprint(
        "Module:Buck_12V_5A_Carrier", "U1", "BUCK_12V_5A", 83, 18,
        [
            pad_th("IN+", -21.0, -8.0, 3.8, 1.8, net_map["+24V_SW"], "+24V_SW", "rect"),
            pad_th("IN-", -21.0, 8.0, 3.8, 1.8, net_map["GND"], "GND"),
            pad_th("OUT+", 21.0, -8.0, 3.8, 1.8, net_map["+12V_VRX"], "+12V_VRX", "rect"),
            pad_th("OUT-", 21.0, 8.0, 3.8, 1.8, net_map["GND"], "GND"),
            fp_rect(-23.5, -11.5, 23.5, 11.5),
        ],
        ref_offset=(0, 0),
    ))

    # J2: XT60-F 12V Output to VRX Radxa (right edge)
    lines.append(footprint(
        "Connector:XT60_Vertical", "J2", "XT60_12V_VRX", 112, 18.6,
        [
            pad_th("1", 0, -3.6, 5.2, 3.4, net_map["+12V_VRX"], "+12V_VRX", "rect"),
            pad_th("2", 0, 3.6, 5.2, 3.4, net_map["GND"], "GND"),
            fp_rect(-4.5, -8.0, 4.5, 8.0),
        ],
        ref_offset=(0, 10.2),
    ))

    # U2: SW3518S / XY-PDS100 Module #1 (Nomad JR 9V PD)
    lines.append(footprint(
        "Module:SW3518S_PD_Carrier", "U2", "PD1_NOMAD_JR", 24, 52,
        [
            pad_th("IN+", -6.0, -10.0, 3.6, 1.6, net_map["+24V_SW"], "+24V_SW", "rect"),
            pad_th("IN-", 6.0, -10.0, 3.6, 1.6, net_map["GND"], "GND"),
            fp_rect(-14.5, -13.0, 14.5, 21.5),
        ],
        ref_offset=(0, 0),
    ))

    # U3: SW3518S / XY-PDS100 Module #2 (Steam Frame PD IN)
    lines.append(footprint(
        "Module:SW3518S_PD_Carrier", "U3", "PD2_STEAMFRAME", 62, 52,
        [
            pad_th("IN+", -6.0, -10.0, 3.6, 1.6, net_map["+24V_SW"], "+24V_SW", "rect"),
            pad_th("IN-", 6.0, -10.0, 3.6, 1.6, net_map["GND"], "GND"),
            fp_rect(-14.5, -13.0, 14.5, 21.5),
        ],
        ref_offset=(0, 0),
    ))

    # J3: USB-C 6-pin Breakout (Data IN from MOGOOD Splitter, bottom edge)
    # Pins (2.54mm pitch): 1=VBUS, 2=GND, 3=D+, 4=D-, 5=CC1, 6=CC2
    j3_nets = ["VBUS_IN", "GND", "USB_DP", "USB_DM", "USB_CC1", "USB_CC2"]
    j3_pads = [
        pad_th(str(i + 1), (i - 2.5) * 2.54, 0, 1.8, 1.0, net_map[n], n, "rect" if i == 0 else "circle")
        for i, n in enumerate(j3_nets)
    ]
    j3_pads.append(fp_rect(-9.0, -3.5, 9.0, 8.0))
    lines.append(footprint("Module:USBC_6Pin_Breakout", "J3", "USBC_DATA_IN", 94, 60, j3_pads, ref_offset=(0, 4.5)))

    # J4: USB-C 6-pin Breakout (Data OUT to Radxa Zero 3W OTG, right edge)
    j4_nets = ["VBUS_OUT", "GND", "USB_DP", "USB_DM", "USB_CC1", "USB_CC2"]
    j4_pads = [
        pad_th(str(i + 1), 0, (i - 2.5) * 2.54, 1.8, 1.0, net_map[n], n, "rect" if i == 0 else "circle")
        for i, n in enumerate(j4_nets)
    ]
    j4_pads.append(fp_rect(-3.5, -9.0, 8.0, 9.0))
    lines.append(footprint("Module:USBC_6Pin_Breakout", "J4", "USBC_RADXA_OTG", 111, 52, j4_pads, ref_offset=(4.5, 0)))

    # JP1: 3-pin 2.54mm Header for VBUS Mode (1=VBUS_IN, 2=VBUS_OUT, 3=VBUS_1K)
    lines.append(footprint(
        "Connector_PinHeader_2.54mm:PinHeader_1x03", "JP1", "VBUS_MODE", 94, 44,
        [
            pad_th("1", -2.54, 0, 1.8, 1.0, net_map["VBUS_IN"], "VBUS_IN", "rect"),
            pad_th("2", 0.0, 0, 1.8, 1.0, net_map["VBUS_OUT"], "VBUS_OUT"),
            pad_th("3", 2.54, 0, 1.8, 1.0, net_map["VBUS_1K"], "VBUS_1K"),
            fp_rect(-4.0, -1.5, 4.0, 1.5),
        ],
        ref_offset=(-7.0, 0),
    ))

    # R1: 1k Ohm Axial Resistor between VBUS_IN and VBUS_1K
    lines.append(footprint(
        "Resistor_THT:R_Axial_DIN0207_P10.16mm", "R1", "1k", 94, 49.5,
        [
            pad_th("1", -5.08, 0, 1.8, 0.9, net_map["VBUS_IN"], "VBUS_IN"),
            pad_th("2", 5.08, 0, 1.8, 0.9, net_map["VBUS_1K"], "VBUS_1K"),
            fp_rect(-3.2, -1.2, 3.2, 1.2),
        ],
        ref_offset=(-8.5, 0),
    ))

    # ---- Copper Power Tracks (F.Cu, 2.5 mm wide = >10A on 2oz Cu) ----
    # +24V_IN: J1.1 (8, 18) -> F1.1 (20, 18)
    lines.append(segment(8, 18, 20, 18, 2.5, "F.Cu", net_map["+24V_IN"]))
    # +24V_FUSED: F1.2 (34, 18) -> SW1.1 (34, 28)
    lines.append(segment(34, 18, 34, 28, 2.5, "F.Cu", net_map["+24V_FUSED"]))
    # +24V_SW distribution bus: SW1.2 (39.08, 28) -> (42, 16) -> D1.1 (47, 16) -> C1.1 (54, 18) -> U1.IN+ (62, 10)
    lines.append(segment(39.08, 28, 42, 25, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(42, 25, 42, 16, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(42, 16, 47, 16, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(47, 16, 54, 18, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(54, 18, 58, 10, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(58, 10, 62, 10, 2.5, "F.Cu", net_map["+24V_SW"]))
    # +24V_SW down to U2.IN+ (18, 42) and U3.IN+ (56, 42)
    lines.append(segment(39.08, 28, 39.08, 35, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(39.08, 35, 18, 35, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(18, 35, 18, 42, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(39.08, 35, 56, 35, 2.5, "F.Cu", net_map["+24V_SW"]))
    lines.append(segment(56, 35, 56, 42, 2.5, "F.Cu", net_map["+24V_SW"]))

    # +12V_VRX: U1.OUT+ (104, 10) -> J2.1 (112, 15)
    lines.append(segment(104, 10, 112, 10, 2.5, "F.Cu", net_map["+12V_VRX"]))
    lines.append(segment(112, 10, 112, 15, 2.5, "F.Cu", net_map["+12V_VRX"]))

    # ---- USB-C 2.0 Data & VBUS Selector Tracks (F.Cu, zero crossings) ----
    # J3 pins at y=60: x = 87.65(VBUS_IN), 90.19(GND), 92.73(DP), 95.27(DM), 97.81(CC1), 100.35(CC2)
    # J4 pins at x=111: y = 45.65(VBUS_OUT), 48.19(GND), 50.73(DP), 53.27(DM), 55.81(CC1), 58.35(CC2)
    lines.append(segment(92.73, 60, 92.73, 55.0, 0.3, "F.Cu", net_map["USB_DP"]))
    lines.append(segment(92.73, 55.0, 105.0, 50.73, 0.3, "F.Cu", net_map["USB_DP"]))
    lines.append(segment(105.0, 50.73, 111.0, 50.73, 0.3, "F.Cu", net_map["USB_DP"]))

    lines.append(segment(95.27, 60, 95.27, 56.0, 0.3, "F.Cu", net_map["USB_DM"]))
    lines.append(segment(95.27, 56.0, 105.0, 53.27, 0.3, "F.Cu", net_map["USB_DM"]))
    lines.append(segment(105.0, 53.27, 111.0, 53.27, 0.3, "F.Cu", net_map["USB_DM"]))

    lines.append(segment(97.81, 60, 97.81, 57.5, 0.3, "F.Cu", net_map["USB_CC1"]))
    lines.append(segment(97.81, 57.5, 106.0, 55.81, 0.3, "F.Cu", net_map["USB_CC1"]))
    lines.append(segment(106.0, 55.81, 111.0, 55.81, 0.3, "F.Cu", net_map["USB_CC1"]))

    lines.append(segment(100.35, 60, 100.35, 58.35, 0.3, "F.Cu", net_map["USB_CC2"]))
    lines.append(segment(100.35, 58.35, 111.0, 58.35, 0.3, "F.Cu", net_map["USB_CC2"]))

    # VBUS_IN: J3.1 (87.65, 60) -> R1.1 (88.92, 49.5) -> JP1.1 (91.46, 44)
    lines.append(segment(87.65, 60, 88.92, 49.5, 0.5, "F.Cu", net_map["VBUS_IN"]))
    lines.append(segment(88.92, 49.5, 91.46, 44, 0.5, "F.Cu", net_map["VBUS_IN"]))
    # VBUS_1K: R1.2 (99.08, 49.5) -> JP1.3 (96.54, 44)
    lines.append(segment(99.08, 49.5, 96.54, 44, 0.5, "F.Cu", net_map["VBUS_1K"]))
    # VBUS_OUT: JP1.2 (94, 44) -> UP to (94, 40.5) -> right to (105, 40.5) -> J4.1 (111, 45.65)
    lines.append(segment(94.0, 44.0, 94.0, 40.5, 0.5, "F.Cu", net_map["VBUS_OUT"]))
    lines.append(segment(94.0, 40.5, 105.0, 40.5, 0.5, "F.Cu", net_map["VBUS_OUT"]))
    lines.append(segment(105.0, 40.5, 111.0, 45.65, 0.5, "F.Cu", net_map["VBUS_OUT"]))

    # Full B.Cu Solid Ground Plane (Zone)
    lines.append(f'''  (zone (net {net_map["GND"]}) (net_name "GND") (layer "B.Cu") (uuid "{uid()}")
    (hatch edge 0.5)
    (connect_pads (clearance 0.4))
    (min_thickness 0.25)
    (fill yes (thermal_gap 0.5) (thermal_bridge_width 0.8))
    (polygon
      (pts
        (xy 1.0 1.0) (xy {W - 1.0:.2f} 1.0) (xy {W - 1.0:.2f} {H - 1.0:.2f}) (xy 1.0 {H - 1.0:.2f})
      )
    )
  )''')

    lines.append(')')
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


if __name__ == "__main__":
    pro_path = OUT_DIR / "power_station.kicad_pro"
    pcb_path = OUT_DIR / "power_station.kicad_pcb"
    write_kicad_pro(pro_path)
    write_kicad_pcb(pcb_path)
    print(f"Generated:\n  - {pro_path}\n  - {pcb_path}")
