# G29-CRSF Hub (`g29_crsf` — Waveshare RP2350-USB-A)

Firmware dual-core pour **Waveshare RP2350-USB-A** transformant un volant **Logitech G29** (en mode PS4) en **émetteur CRSF 16 canaux @ 166,7 Hz** vers un module **RadioMaster Nomad (ExpressLRS)** et servant de **hub central unifié (100 % filaire, zéro Wi-Fi)** pour le casque **Steam Frame (`steamframe-fpv`)**.

---

## Architecture Unifiée (100 % Filaire)

```text
[Volant + Pédales G29]
        │ (USB-A Host PIO-USB GP12/13)
        ▼
[Waveshare RP2350-USB-A]
   ├── GP0 (TX) / GP1 (RX) @ 420 000 bauds ◄═══► [RadioMaster Nomad (ELRS)]
   │      • Aller  : CRSF 16ch @ 166.7 Hz (CH1-5 = G29, CH6-8 = Head-Tracking)
   │      • Retour : Télémétrie CRSF véhicule (Attitude, Batt, GPS, LQ/RSSI)
   │
   └── UART GP4/GP5 @ 460 800 bauds (ou USB-C /dev/ttyACM0)
        ▼
[Radxa Zero 3W (VRX)] ◄══► [Splitter USB-C PD] ◄══► [Casque Steam Frame]
```

### Ce qui est centralisé sur la RP2350 :
1. **Pilotage G29 (`CH1..CH5`) ou Steam Controller externe (`$SRC,EXT` + `$RC,...`)** : Volant/Stick (`CH1`), Accélérateur avec boîte séquentielle R/N/1/2/3 (`CH2`), Frein (`CH3`), Embrayage (`CH4`), Armement (`CH5`). En mode `EXT`, la RP2350 applique un **watchdog failsafe de `400 ms`** sur `$RC` et fonctionne même si le G29 est débranché.
2. **Mixage Head-Tracking (`CH6..CH8`)** : Réception des trames `$HT,<pan>,<tilt>,<roll>` (valeurs CRSF `172..1811`, neutre `992`) depuis le casque via la Radxa Zero 3W (`Serial2` à `460 800 bauds` ou `Serial` USB-C), avec **watchdog de recentrage automatique à `500 ms`**.
3. **Relais Télémétrie & État Cockpit** :
   - État actif à 20 Hz (`$G29,ARM=...,GEAR=...,THROT=...,BRAKE=...,FFB=...,VIB=...,FAIL=...,SRC=G29|EXT`).
   - Événements boutons immédiats (`$G29_EVT,BTN=...`) pour piloter l'OSD, le DVR, le mode de projection VR et la Tare Head-Tracking depuis le volant.
   - Relais complet des trames CRSF valides reçues sur `GP1` (`$CRSF,<HEX>`) vers l'OSD de `steamframe-fpv`, tout en conservant le calcul local de rugosité (`0x1E`) pour le retour de force haptique du volant.

---

## Brochage Waveshare RP2350-USB-A

| Broche | Fonction | Cible |
| :--- | :--- | :--- |
| **USB-A (GP12/GP13)** | USB Host PIO-USB | Volant Logitech G29 (mode PS4) |
| **GP0 (Serial1 TX)** | CRSF TX `420 000 bauds` | RadioMaster Nomad (Baie JR / RX) |
| **GP1 (Serial1 RX)** | CRSF RX `420 000 bauds` | RadioMaster Nomad (Télémétrie) |
| **GP4 (Serial2 TX)** | Pont Cockpit TX `460 800 bauds` | Radxa Zero 3W RX (`radxa_g29_relay.py`) |
| **GP5 (Serial2 RX)** | Pont Cockpit RX `460 800 bauds` | Radxa Zero 3W TX (`radxa_g29_relay.py`) |
| **USB-C natif** | Série CDC + Flash | Liaison directe alternative ou debug |
| **GP16** | LED RGB WS2812 | État armement / rapport engagé / failsafe |

---

## Mapping Complet des Touches du Logitech G29

### 1. Conduite, Radio CRSF & Retour de Force (RP2350)
| Touche / Axe G29 | Action | Canal / Effet |
| :--- | :--- | :--- |
| **Volant** | Direction | `CH1` (plage `40..900°`, expo configurable) |
| **Pédale Accélérateur** | Gaz progressifs selon rapport (`R`, `1`, `2`, `3`) | `CH2` |
| **Pédale Frein** | Frein | `CH3` |
| **Pédale Embrayage** | Embrayage | `CH4` |
| **`R2`** | Bascule **Armé / Désarmé** *(au point mort `N`, gaz relâchés)* | `CH5` (`AUX1`) |
| **Palette droite (`R1`) / gauche (`L1`)** | Monter / rétrograder un rapport (`R ⇄ N ⇄ 1 ⇄ 2 ⇄ 3`) | Boîte séquentielle + LEDs |
| **Molette rouge (`CW` / `CCW`)** | Dureté du ressort de centrage FFB (`0..255`) | Retour de force |
| **Boutons `+` / `-`** | Intensité des vibrations haptiques (`0..100 %`, `0` = coupé) | Haptique volant |
| **Bouton central `Enter`** *(appui 2 s désarmé)* | Sauvegarde des réglages en mémoire Flash (EEPROM) | Persistance |

### 2. Commandes Cockpit SteamFrame FPV (`$G29_EVT` via Radxa / USB)
| Touche G29 | Action dans `steamframe-fpv` | Toast OSD |
| :--- | :--- | :--- |
| **`Croix (✕)`**, **`PS`** ou **`R3`** | **Tare Head-Tracking** (recentre la vue et la nacelle) | `TARE HT OK` |
| **`Rond (○)`** ou **`Share`** | **Enregistrement DVR** (Démarrer / Arrêter) | `DVR REC` / `DVR STOP` |
| **`Triangle (△)`** | **Incrustation OSD** (Afficher / Masquer) | `OSD ON` / `OSD OFF` |
| **`Carré (□)`** | **Mode de projection VR** (`Dome140` ➔ `Cylinder140` ➔ `FlatQuad`) | `PROJ: ...` |
| **`D-Pad` Haut / Bas** | **Trim Tilt** caméra (`+1°` / `-1°`) | `TILT +1` / `TILT -1` |
| **`D-Pad` Gauche / Droite** | **Trim Pan** caméra (`-1°` / `+1°`) | `PAN -1` / `PAN +1` |
| **`Options`**, **`L3`** | Réservés (libres pour extensions futures) | — |

---

## Commandes Série (`Serial` & `Serial2`)

| Commande | Description |
| :--- | :--- |
| `$SRC,G29` / `$SRC,EXT` | Bascule la source de conduite active (Volant G29 ou Steam Controller externe, désarmé uniquement) |
| `$RC,<dir>,<gaz>,<frn>,<emb>,<arm>,<gear>` | Injecte la conduite externe (`CH1..CH5`, valeurs CRSF `172..1811`, watchdog `400 ms`) en mode `EXT` |
| `$HT,<pan>,<tilt>,<roll>` | Injecte le Head-Tracking sur `CH6, CH7, CH8` (`172..1811`) |
| `D=<0..255>` | Règle la dureté du ressort FFB (sauvegarde différée si armé) |
| `T=<0..100>` | Règle l'intensité des vibrations haptiques (`0` = désactivé) |
| `P=<40..900>` | Plage de rotation du volant en degrés (désarmé uniquement) |
| `X=<0.0..0.8>` | Expo volant (désarmé uniquement) |
| `V/A/F/E=<ch>` | Remappage des canaux Volant / Accel / Frein / Embrayage |
| `W=<0\|1>` | Active/désactive l'écho des trames `$G29`/`$CRSF` sur USB-C (`1` par défaut) |
| `?` / `S` / `R` / `B` | Afficher config / Sauvegarder EEPROM / Reset usine / BOOTSEL |

---

## Compilation (`arduino-cli`)

```bash
arduino-cli compile --fqbn rp2040:rp2040:waveshare_rp2350_plus:usbstack=tinyusb --build-path ./build .
```
