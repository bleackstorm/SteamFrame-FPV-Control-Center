# SteamFrame FPV (`steamframe-fpv` v0.2.0)

Application graphique et VR native **Linux / SteamOS (ARM64 & x86_64)** en **Rust**, conçue pour le casque **Steam Frame** avec :

- **Récepteur Eachine Sphere Link VRX** : Carte **Radxa Zero 3W** (`OpenIPC` / `RubyFPV` avec adaptateur **RTL8812EU** 5.8 GHz, canal par défaut `161`, profils `720p60`, `1080p60`, `1080p90`, `720p120`), via **USB-C OTG RNDIS** (UDP `raw` NAL ou `rtp`, `H.264` / `H.265`) ou **Mini-HDMI + carte capture USB-C UVC**.
- **Module RadioMaster Nomad (ExpressLRS Backpack)** : Envoi temps réel du suivi de tête (**Head-Tracking Pan / Tilt / Roll**) en **Wi-Fi UDP** (`MSPv2 0x0383`, `CRSF 0x16` ou `MAVLink v1 RC Override`).

---

## Architecture & Fonctionnalités (v0.2)

- **Acquisition Vidéo Résiliente (`src/video_usb.rs`)** : Superviseur GStreamer dédié avec reconnexion automatique (backoff exponentiel), gestion de perte de signal et mire de veille animée si le VRX est hors ligne.
- **Rendu OpenXR + Vulkan (`src/vulkan_xr.rs`, `src/dome_projection.rs`)** :
  - Support natif `XR_KHR_vulkan_enable2` avec 3 modes de projection VR : **Dôme 140°** (`Equirect2`), **Cylindre 140°** (`Cylinder`) et **Écran Plat** (`Quad`).
  - Correction radiale en barillet temps réel (`k1`, `k2`, FOV) par table LUT 32-bit précalculée (`DomeWarpLut`).
  - Bascule à chaud **Mode VR ON / OFF** et repli automatique en **Mode Bureau / Simulation** si aucun runtime OpenXR (Monado / SteamVR) n'est actif.
- **Suivi de Tête RadioMaster Nomad (`src/nomad_elrs.rs`)** :
  - **`msp`** (défaut) : `MSPv2 SET_PTR (0x0383)` avec CRC8 DVB-S2 sur `10.0.0.1:14550` (voir [docs/nomad_backpack_flash.md](docs/nomad_backpack_flash.md) pour le patch UDP Backpack).
  - **`crsf`** : Trames `RC_CHANNELS_PACKED (0x16)` (11 bits `172..1811`).
  - **`mavlink`** : `MAVLink v1 RC_CHANNELS_OVERRIDE` + `HEARTBEAT` (ex. `elrs_txbp.local:14555`).
  - Fonction **Tare (Recentrer la tête)** à chaud depuis l'IHM.
- **Télémétrie & OSD Vectoriel (`src/telemetry_osd.rs`)** :
  - Récepteur UDP (`14551` par défaut) décodant **MAVLink v1/v2** et **CRSF** avec validation **CRC-16 / CRC-8 DVB-S2**.
  - Incrustation OSD zéro-allocation (`StackStr`) : horizon artificiel, ruban de cap, radar gimbal Pan/Tilt, tension/courant batterie, LQ/RSSI, vitesse, altitude/VSI, mode de projection et indicateur `REC`.
- **Enregistreur DVR Intégré (`src/dvr.rs`)** :
  - Conteneurs **`mkv`** (Matroska résistant aux coupures) ou **`mp4`** fragmenté, sans écrasement de fichier existant.
  - Mode **`copy`** (flux natif H.264/H.265 direct 0 % CPU en RNDIS) ou **`composited`** / **`osd`** (ré-encodage x264 avec OSD et correction optique incrustés).

---

## Interfaces Graphiques & Mode CLI

1. **GPUI (`--gui-engine gpui`, par défaut)** (`src/gui_gpui.rs`) : Interface GPU-accélérée organisée en 4 onglets :
   - **`📹 Cockpit`** : Retour vidéo plein écran + bandeau HUD flottant activable/désactivable.
   - **`⚙️ Réglages`** : Configuration VRX/UVC, presets réseau Nomad, édition IP/Port, **Mock Manuel Pan/Tilt/Roll** (envoi unitaire ou continu 50 Hz), projection VR et DVR.
   - **`📊 Télémétrie`** : Jauges CRSF Pan/Tilt/Roll et métriques de vol/lien radio.
   - **`📜 Logs`** : Console filtrable (`Tous`, `Warn / Erreurs`, `Erreurs seules`) synchronisée sans verrou avec `steamframe_fpv.log`.
2. **egui (`--gui-engine egui`)** (`src/gui.rs`) : Interface de contrôle classique complète (sliders optiques temps réel, simulation manuelle, sélecteurs UVC/RNDIS, journal diagnostic).
3. **Mode Ligne de Commande (`--no-gui`)** : Exécution sans fenêtre graphique pour bancs de test ou usage embarqué.

---

## Deux modes de branchement USB (VRX Sphere Link)

### Option A : Port USB-C OTG (`--usb-video-mode rndis`, défaut)
- **Câblage** : Câble USB-C direct entre le port **USB OTG** de la Radxa Zero 3W et le Steam Frame.
- **Configuration** :
  1. Cliquez sur **`⚡ Lancer setup_usb_rndis.sh`** (ou `scripts/setup_usb_rndis.sh`) pour configurer `usb0` (`192.168.1.10/24`).
  2. Choisissez votre **Canal 5.8 GHz** (`161` par défaut) et cliquez sur **`🔧 Config Canal par SSH`** pour configurer la Radxa (`192.168.1.1`).

### Option B : Sortie Mini-HDMI (`--usb-video-mode uvc`)
- **Câblage** : Mini-HDMI du VRX vers une clé d'acquisition **HDMI vers USB-C UVC** (`/dev/video0`), avec alimentation 3S du VRX.
- **Avantage** : Plug-and-play sans configuration réseau.

---

## Installation, Compilation et Lancement

### 1A. Dépendances sur Ubuntu / Debian
```bash
sudo apt update && sudo apt install -y \
  build-essential pkg-config \
  libglib2.0-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-libav \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgl1-mesa-dev v4l-utils
```

### 1B. Dépendances sur Steam Frame (SteamOS / Arch Linux)
```bash
sudo steamos-readonly disable
sudo pacman -Sy --needed base-devel pkgconf rust cargo \
  gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav v4l-utils \
  openxr vulkan-icd-loader libxkbcommon libxkbcommon-x11 wayland
```

### 2. Compilation et Lancement
```bash
cargo build --release
./launch.sh
```
Le script [launch.sh](launch.sh) prépare `libxkbcommon-x11.so` si besoin, compile en `--release` si le binaire est absent et transmet tous les arguments CLI à `./target/release/steamframe-fpv`.

---

## Options CLI principales (`./target/release/steamframe-fpv --help`)

| Option | Défaut | Description |
| --- | --- | --- |
| `--gui-engine` | `gpui` | Moteur IHM : `gpui` ou `egui` |
| `--no-gui` | `false` | Lance uniquement le moteur sans IHM |
| `--headless` | `false` | Désactive OpenXR (mode Bureau / test) |
| `--usb-video-mode` | `rndis` | Acquisition vidéo : `rndis` ou `uvc` |
| `--uvc-device` | `/dev/video0` | Périphérique V4L2 en mode `uvc` |
| `--usb-bind-ip` / `--video-udp-port` | `0.0.0.0` / `5600` | IP et port UDP d'écoute vidéo |
| `--codec` / `--stream-transport` | `h264` / `raw` | Codec (`h264`, `h265`) et transport (`raw`, `rtp`) |
| `--video-width` / `--video-height` | `1280` / `720` | Résolution cible de la swapchain / aperçu |
| `--projection-mode` | `dome` | Projection VR : `dome`, `cylinder`, `flat` |
| `--camera-fov-deg` / `--lens-k1` / `--lens-k2` | `140.0` / `-0.14` / `0.03` | Paramètres optiques de dé-distorsion |
| `--head-tracking-enabled` | `false` | Active l'envoi UDP vers le Nomad au démarrage |
| `--ht-protocol` | `msp` | Protocole Head-Tracking : `msp`, `crsf`, `mavlink` |
| `--nomad-ip` / `--nomad-port` | `10.0.0.1` / `14550` | Cible UDP du Backpack ExpressLRS |
| `--telemetry-enabled` / `--telemetry-udp-port` | `false` / `14551` | Active l'OSD et écoute MAVLink / CRSF |
| `--dvr-dir` / `--dvr-format` / `--dvr-mode` | `recordings` / `mkv` / `copy` | Dossier, conteneur (`mkv`, `mp4`) et mode (`copy`, `composited`) |
| `--log-file` | `steamframe_fpv.log` | Fichier de journalisation persistant |

---

## Tests & Validation

```bash
# Tests unitaires (projection optique, protocoles Nomad, CRC télémétrie, pipeline GStreamer, DVR)
cargo test

# Banc de validation complet OpenXR + Vulkan + Head-Tracking (avec Monado simulé)
./scripts/test_openxr_pipeline.sh
./scripts/autonomous_openxr_test.sh
```
