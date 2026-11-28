# SteamFrame FPV — Station d'Alimentation Custom (PCB + Boîtier 3D)

Station de base tout-en-un alimentée sur **secteur 24 V** (ou **LiPo 6S** sur le terrain) qui réunit :
1. **Sortie 12 V / 5 A (`XT60`)** ➔ VRX Eachine Sphere Link (Radxa Zero 3W)
2. **Sortie USB-C PD #1 (`SW3518S`)** ➔ Boîtier JR du RadioMaster Nomad (négocie son 9 V + régulateur 5 V RP2350)
3. **Sortie USB-C PD #2 (`SW3518S`, indépendante)** ➔ Entrée `PD IN` du Splitter **MOGOOD 60 W PD** vers le **Steam Frame**
4. **Pont USB-C 2.0 Data + Sélecteur VBUS intégré (`JP1`)** ➔ Relie la sortie Data du Splitter MOGOOD à la Radxa Zero 3W (`usb0`) en éliminant le retour 5 V parasite
5. **Boîtier 3D avec berceaux à glissière + sangles velcro** plaçant le **VRX** et le **Nomad** aux deux extrémités opposées (isolation RF) + **écrou trépied 1/4"-20** et patins bureau.

---

## Contenu du dossier

- [pcb/power_station.kicad_pro](pcb/power_station.kicad_pro) & [pcb/power_station.kicad_pcb](pcb/power_station.kicad_pcb) — Carte Carrier Board **120 × 75 mm**, 2 couches, 100 % traversant (soudable à la main).
- [pcb/generate_kicad.py](pcb/generate_kicad.py) — Script Python générateur du PCB (modifiable si tu changes un module).
- [case/power_station_case.scad](case/power_station_case.scad) — Boîtier 3D paramétrique OpenSCAD (`bottom`, `lid`, `cradle_vrx`, `cradle_nomad`).

---

## Architecture & Câblage

```text
[Secteur 230V] ──► [Alim DC 24V / 6A] (ou LiPo 6S)
                          │ (XT60-M)
   ┌──────────────────────▼───────────────────────────────────────────┐
   │ PCB CARRIER BOARD (120 x 75 mm, 2 couches, cuivre 2 oz)          │
   │                                                                  │
   │  [J1: XT60 IN] ─► [F1: Fusible 10A] ─► [SW1: Inter 10A]          │
   │                         │  [D1: TVS P6KE30A]  [C1: 470uF 35V]    │
   │         ┌───────────────┼───────────────────────┐                │
   │         ▼               ▼                       ▼                │
   │  [U1: Buck 12V 5A]  [U2: PD #1 SW3518S]   [U3: PD #2 SW3518S]    │
   │         │               │                       │                │
   │  [J2: XT60 OUT]     [USB-C PD #1]           [USB-C PD #2]        │
   │         │               │                       │                │
   │  [J4: DATA OUT] ◄── [JP1: VBUS / R1 1k] ◄── [J3: DATA IN]        │
   └─────────┼───────────────┼───────────────────────┼────────────────┘
             │               │                       │
      ┌──────▼──────┐  ┌─────▼──────────┐     ┌──────▼──────────────┐
      │ VRX Radxa   │  │ Boîtier JR     │     │ Splitter MOGOOD     │
      │ (12V XT60 + │  │ Nomad + RP2350 │     │ (PD IN + Data OUT)  │
      │  OTG usb0)  │  │ (négocie 9V)   │     └──────────┬──────────┘
      └─────────────┘  └────────────────┘                ▼
                                                  [Steam Frame]
```

### Modes du cavalier `JP1` (gestion du 5 V sur la ligne Data MOGOOD ➔ Radxa)
- **Sans cavalier (recommandé en premier test)** : `VBUS` **100 % coupé** (0 V envoyé vers la Radxa).
- **Cavalier sur `2–3`** : `VBUS` relié via **`R1 = 1 kΩ`** (à utiliser si la Radxa Zero 3W exige la détection logique de `VBUS` pour monter `usb0`, sans laisser passer de courant).
- **Cavalier sur `1–2`** : `VBUS` direct (bypass).

---

## Liste des composants (BOM)

### Électronique (sur le PCB)
| Réf. | Qté | Composant | Détails |
| :--- | :-: | :--- | :--- |
| **PCB** | 1 | Carrier Board `120 × 75 mm` | 2 couches, **cuivre 2 oz**, FR-4 1,6 mm (JLCPCB ~5 € les 5) |
| **J1 / J2** | 2 | Connecteurs XT60 | 1× **XT60-M** (entrée 24 V) + 1× **XT60-F** (sortie 12 V VRX) |
| **F1** | 1 | Porte-fusible + Fusible **10 A** | Format 5×20 mm ou lame auto (pas 14 mm) |
| **SW1** | 1 | Bornier 2 broches 5,08 mm + Interrupteur | Interrupteur à bascule panneau **19,5 × 13 mm**, **≥ 10 A DC** |
| **D1** | 1 | Diode TVS **P6KE30A** (unidirectionnelle) | Protection surtension > 30 V et crowbar anti-inversion |
| **C1** | 1 | Condensateur électrolytique **470 µF / 35 V** | Pas 5 mm, Ø 10 mm (filtrage transitoires) |
| **U1** | 1 | Module **Buck 24 V → 12 V / 5 A** | Fixe 12 V 5 A ou **XL4015 5 A** réglé à 12,0 V (empreinte 48 × 24 mm) |
| **U2 / U3** | 2 | Modules **USB-C PD DC-DC (`SW3518S` / `XY-PDS100`)** | Entrée 6–32 V, sortie USB-C PD 65–100 W |
| **J3 / J4** | 2 | Breakouts **USB-C femelle 6 broches** | `VBUS, GND, D+, D-, CC1, CC2` au pas 2,54 mm |
| **JP1** | 1 | Barrette mâle 1×3 (2,54 mm) + 1 cavalier | Sélection mode `VBUS` |
| **R1** | 1 | Résistance **1 kΩ** (1/4 W axiale) | Détection `VBUS` sans courant |

### Alimentation & Mécanique (Boîtier 3D)
- **1× Alimentation secteur DC 24 V / 6 A (144 W)** équipée d'une fiche **XT60-F**
- **1× Écrou hexagonal 1/4"-20** (standard trépied photo, 11,1 mm sur plats) à glisser dans la cage sous le PCB
- **8× Vis M3 × 8 mm** (4 pour fixer le PCB + 4 pour le couvercle)
- **4× Patins silicone Ø 12 mm** (dessous du boîtier pour usage bureau)
- **2× Sangles velcro FPV 20 mm** (maintien du VRX et du Nomad dans leurs berceaux)
- **2× Câbles USB-C courts (10–15 cm)** : `PD #2 ➔ MOGOOD PD IN` et `DATA OUT ➔ Radxa OTG`

---

## Fabrication

### 1. Commander le PCB (JLCPCB / PCBWay)
1. Ouvre [pcb/power_station.kicad_pcb](pcb/power_station.kicad_pcb) dans **KiCad 8**.
2. Appuie sur **`B`** pour remplir le plan de masse (`B.Cu` `GND`), puis lance un contrôle DRC.
3. Exporte les **Gerbers + fichiers de perçage (Excellon)** en `.zip`.
4. Sur JLCPCB : sélectionne **2 Layers**, **1.6 mm**, et **Outer Copper Weight = `2 oz`** (recommandé pour les pistes 10 A).

### 2. Imprimer le boîtier 3D (OpenSCAD)
1. Ouvre [case/power_station_case.scad](case/power_station_case.scad) dans **OpenSCAD**.
2. Ajuste si besoin les cotes en haut du fichier (`vrx_w`, `vrx_d`, `nomad_w`, `nomad_d`).
3. Change la variable `part` pour exporter les 4 fichiers `.stl` :
   - `"bottom"` (base + cage écrou trépied + clip MOGOOD)
   - `"lid"` (couvercle ventilé + rails queue d'aronde espacés RF)
   - `"cradle_vrx"` (berceau gauche VRX Radxa)
   - `"cradle_nomad"` (berceau droit Nomad + boîtier JR avec passage câble G29)
4. Impression conseillée : **PETG ou ASA** (résiste mieux à la chaleur des modules buck/PD que le PLA), remplissage 25 %, 3–4 périmètres.

---

## Checklist avant première mise sous tension
1. Régler `U1` (si buck réglable XL4015) à **12,0 V à vide** au multimètre avant de souder/brancher le VRX.
2. Vérifier la continuité et l'absence de court-circuit entre `+24V_SW`, `+12V_VRX` et `GND`.
3. Tester `U2` et `U3` avec un smartphone / testeur USB-C avant de brancher le Nomad et le Steam Frame.
4. Laisser `JP1` **sans cavalier** pour le premier test : allumer le VRX sur `XT60`, brancher le Splitter MOGOOD, et vérifier que `usb0` (`192.168.1.1`) monte. Si `usb0` ne monte pas, placer le cavalier sur **`2–3` (`1 kΩ`)**.
