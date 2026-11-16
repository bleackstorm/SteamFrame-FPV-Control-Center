# Guide Complet — Station FPV + G29 Tout-en-un (100 % Filaire + Charge PD) & Tests sur PC

Ce guide explique comment câbler, configurer et tester sur **PC Ubuntu** (en attendant le **Steam Frame**) l'architecture unifiée **zéro Wi-Fi** reliant le volant **Logitech G29**, la **Waveshare RP2350 (`g29_crsf`)**, le **RadioMaster Nomad (ELRS)** et le **VRX Radxa Zero 3W**.

---

## 1. Câblage Matériel (Poste de Pilotage + Splitter USB-C PD)

```text
[Alim 24V G29] ──► Volant G29 ──(USB-A)──► [Waveshare RP2350-USB-A]
                                                │          │
                      CRSF 420k (GP0/GP1/GND) ◄─┘          └─► UART GP4(TX)/GP5(RX)/GND (460 800 bauds)
                                │                              (ou câble USB-C RP2350 ⇄ Radxa)
                                ▼                                        │
                      [RadioMaster Nomad]                                ▼
                      (Wi-Fi Backpack OFF)                      [Radxa Zero 3W (VRX)]
                                                                         │ (USB-C OTG RNDIS usb0)
                                                                         ▼
[Chargeur / Module USB-C PD 45-65W] ──► (Port PD In) ──► [Splitter USB-C Data + PD]
                                                                         │
                                                      1 seul câble USB-C │ (Data usb0 + Charge PD)
                                                                         ▼
                                                              [PC Ubuntu / Steam Frame]
```

### Détail des connexions :
1. **Volant G29 ➔ RP2350** : Câble USB-A du volant branché sur le port USB-A Host de la RP2350 (commutateur du volant sur **PS4**).
2. **RP2350 ➔ RadioMaster Nomad** :
   - `GP0` (TX RP2350) ➔ RX Baie JR Nomad
   - `GP1` (RX RP2350) ➔ TX Baie JR Nomad
   - `GND` ➔ `GND`
3. **RP2350 ➔ Radxa Zero 3W (UART GPIO 40 broches — recommandé : `UART4_M1` `/dev/ttyS4`)** :
   *(Le port USB Host de la Radxa est déjà occupé par le récepteur radio RTL8812EU. On évite **Pin 8/10 (`UART2`)** qui sert de console debug U-Boot à 1,5 Mbauds, ainsi que **Pin 3/5 (`UART3`)** qui possède des résistances pull-up I2C.)*
   - **`GP4` (TX RP2350)** ➔ **Pin 16 (`UART4_RX_M1`)** sur la Radxa Zero 3W
   - **`GP5` (RX RP2350)** ➔ **Pin 18 (`UART4_TX_M1`)** sur la Radxa Zero 3W
   - **`GND` (RP2350)** ➔ **Pin 14 ou Pin 20 (`GND`)** sur la Radxa Zero 3W
   - *(Alternative possible sans pull-up : **`UART5_M1`** `/dev/ttyS5` sur **Pin 33 `RX` / Pin 32 `TX` / Pin 34 `GND`**).*
   - *(Niveaux logiques 3.3 V des deux côtés — aucun convertisseur nécessaire. Activez l'overlay **`Enable UART4-M1`** via `sudo rsetup` ➔ `Overlays` si `/dev/ttyS4` n'apparaît pas encore).*
4. **Radxa Zero 3W + Charge PD ➔ PC / Steam Frame** :
   - Branche **Data** du Splitter USB-C ➔ Port **USB-C OTG** de la Radxa (`usb0`).
   - Branche **PD In** du Splitter USB-C ➔ Chargeur USB-C PD (45W/65W).
   - Sortie **Host** du Splitter ➔ Câble USB-C unique vers le **Steam Frame** (ou vers ce PC).

---

## 2. Préparation Logicielle (Une seule fois)

### A. Compiler et flasher la RP2350 (`g29_crsf`)
Branchez la RP2350 en USB-C sur votre PC (maintenez **BOOT** si elle n'apparaît pas sur `/dev/ttyACM0`) :

```bash
cd /home/bleack/projects/g29_crsf
arduino-cli compile --fqbn rp2040:rp2040:waveshare_rp2350_plus:usbstack=tinyusb --build-path ./build .
arduino-cli upload --fqbn rp2040:rp2040:waveshare_rp2350_plus:usbstack=tinyusb --input-dir ./build -p /dev/ttyACM0
```

> Si vous obtenez `Permission denied` sur `/dev/ttyACM0`, ajoutez votre utilisateur au groupe `dialout` :
> `sudo usermod -aG dialout $USER` *(puis déconnectez/reconnectez votre session)*.

### B. Configurer le réseau USB `usb0` et déployer le relais sur la Radxa Zero 3W
Branchez la Radxa Zero 3W en USB-C OTG sur votre PC :

```bash
cd /home/bleack/projects/steamframe_fpv

# 1. Monter l'interface usb0 (192.168.1.10/24 <-> Radxa 192.168.1.1)
./scripts/setup_usb_rndis.sh

# 2. Installer et démarrer le service relais sur la Radxa
./scripts/setup_radxa_g29_bridge.sh
```

### C. Réglages RadioMaster Nomad (script Lua ExpressLRS) & iNav
- **Backpack Wi-Fi du Nomad** : **`Off`** (plus utilisé).
- **Packet Rate** : `100Hz Full` (ou `150Hz`/`250Hz` selon votre RX), **Switch Mode** : **`16ch Rate/2`**.
- **Mapping iNav (`Receiver`)** :
  - `CH1` : Volant | `CH2` : Gaz | `CH3` : Frein | `CH4` : Embrayage | `CH5` : Armement (R2)
  - `CH6` : Head-Tracking **Pan** | `CH7` : Head-Tracking **Tilt** | `CH8` : Head-Tracking **Roll**

---

## 3. Tester sur ce PC Ubuntu (Sans Steam Frame)

### Scénario A — Test rapide avec la RP2350 branchée directement sur le PC *(sans Radxa)*
Permet de valider le volant G29, les boutons OSD/DVR, le retour de télémétrie CRSF et le pilotage `CH6–CH8` sur le Nomad :

1. **Terminal 1 — Relais local** :
   ```bash
   cd /home/bleack/projects/steamframe_fpv
   STEAMFRAME_CASQUE_IP=127.0.0.1 python3 scripts/radxa_g29_relay.py
   ```
2. **Terminal 2 — Lancer `steamframe-fpv` en Mode Bureau** :
   ```bash
   cd /home/bleack/projects/steamframe_fpv
   cargo run --release -- \
     --headless \
     --nomad-ip 127.0.0.1 \
     --nomad-port 14552 \
     --ht-protocol g29 \
     --head-tracking-enabled \
     --telemetry-enabled
   ```

### Scénario B — Test complet Tout-en-un via la Radxa Zero 3W (`usb0`)
Permet de valider la chaîne finale exacte (Vidéo 5.8 GHz + G29 + Head-Tracking + Télémétrie sur un seul câble) :

1. Vérifiez que la Radxa répond :
   ```bash
   ./scripts/setup_usb_rndis.sh
   ```
2. Lancez `steamframe-fpv` avec les réglages par défaut (`192.168.1.1:14552`, protocole `g29`) :
   ```bash
   ./launch.sh --headless --head-tracking-enabled --telemetry-enabled
   ```

---

## 4. Checklist de Validation dans l'Interface (`gpui`)

- **Bandeau / HUD G29** : Affiche `[N] SAFE` (puis `ARMED` à l'appui sur **R2**), `GAZ %`, `FRN %`.
- **Boutons du volant G29** :
  - `Croix` / `PS` / `R3` ➔ Toast **`TARE HT OK`** (recentre le Head-Tracking).
  - `Triangle` ➔ Toast **`OSD ON / OFF`**.
  - `Rond` / `Share` ➔ Toast **`DVR REC / STOP`**.
  - `Carré` ➔ Toast **`PROJ: Dome140 / Cylinder140 / FlatQuad`**.
  - `D-Pad` ➔ Trim **Pan / Tilt** (`±1°`).
- **Onglet `Réglages` ➔ `Mock Manuel Pan/Tilt/Roll`** : Déplacez les curseurs et vérifiez dans iNav (`Receiver`) ou sur vos servos que **CH6, CH7, CH8** bougent en temps réel.
- **Télémétrie OSD** : La batterie, le LQ/RSSI et l'horizon artificiel s'animent automatiquement dès que le véhicule répond au Nomad.

---

## 5. Dépannage Rapide

| Symptôme | Vérification / Solution |
| :--- | :--- |
| `En attente G29 (UDP :14552)` | Sur la Radxa : `ssh root@192.168.1.1 systemctl status steamframe-g29-relay` |
| `radxa_g29_relay.py` ne voit pas la RP2350 | Vérifier `ls /dev/ttyACM* /dev/ttyS*` sur la Radxa (forcer avec `G29_SERIAL_DEV=/dev/ttyS3` dans le service si besoin) |
| `192.168.1.1` ne répond pas au ping | Relancer `./scripts/setup_usb_rndis.sh` et vérifier que le câble USB-C transporte bien les données (pas un câble charge seule) |
| Les servos `CH6–CH8` ne bougent pas | Vérifier que le protocole dans `Réglages` est bien **`G29 Hub ($HT)`** vers **`192.168.1.1:14552`** (ou `127.0.0.1:14552` en test local) |
