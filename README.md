# SteamFrame FPV (`steamframe-fpv` v0.4.10)

> 🇫🇷 **Français** | 🇬🇧 **[English](README.en.md)**

Application graphique et VR native **Linux / SteamOS (ARM64 & x86_64)** en **Rust**, conçue pour le casque **Steam Frame** (et tout casque **OpenXR** compatible Linux/SteamVR/Monado) avec :

- **Récepteur Eachine Sphere Link VRX** : Carte **Radxa Zero 3W** (`OpenIPC` / `RubyFPV` avec adaptateur **RTL8812EU** 5.8 GHz, canal par défaut `161`, profils `720p60`, `1080p60`, `1080p90`, `720p120`), via **USB-C OTG RNDIS** (`usb0` sur `192.168.1.1`) ou **Mini-HDMI + carte capture USB-C UVC**.
- **Station Tout-en-un 100 % Filaire (Zéro Wi-Fi) + Charge PD** : Un **Splitter USB-C (Data + Charge PD)** relie le casque Steam Frame à la Radxa Zero 3W (`usb0`) tout en rechargeant le casque en continu. La **Waveshare RP2350 ([firmware/g29_crsf](firmware/g29_crsf/README.md))** centralise le volant **Logitech G29 (`CH1..CH5`)**, le **Head-Tracking (`CH6..CH8` via `$HT`)**, l'émission CRSF 166,7 Hz vers le **RadioMaster Nomad** et la remontée télémétrique (`$G29`, `$G29_EVT`, `$CRSF`) vers l'OSD sur un seul port UDP **`14552`**.
- **Module RadioMaster Nomad (ExpressLRS)** : Piloté directement en CRSF filaire via `g29_crsf` (mode recommandé **`g29`**, Wi-Fi Backpack coupé) ou en Wi-Fi UDP autonome (`MSPv2 0x0383`, `CRSF 0x16`, `MAVLink v1 RC Override`).

> **Modulaire & utilisable sans matériel complet :** chaque brique est indépendante. Vous pouvez l'utiliser uniquement avec une clé **HDMI-UVC** (Walksnail, HDZero, DJI, analogique), n'importe quelle **manette Linux (`evdev`)** (Xbox, DualSense, 8BitDo, Steam Controller), n'importe quel **casque OpenXR**, ou simplement sur un PC Linux en mode **Bureau + `🧪 Mire` de test** sans véhicule ni VRX.

---

## Architecture & Fonctionnalités (v0.4)

- **Acquisition Vidéo Résiliente & Décodage Matériel (`src/video_usb.rs`)** : Superviseur GStreamer dédié avec sondage matériel automatique (`v4l2h264dec` / `vah264dec` / `vaapih264dec`, idem H.265, repli automatique logiciel `avdec_*`), handoff triple-buffer O(1) (`FrameMailbox`), négociation **DMA-BUF zéro-copie** optionnelle (`--zero-copy-dmabuf`), reconnexion automatique et métriques live (`FPS`, `Jitter`, `Drops`).
- **Rendu OpenXR + Vulkan GPU Compute (`src/vulkan_xr.rs`, `src/vulkan_warp.rs`, `src/engine/xr_session.rs`)** :
  - Support natif `XR_KHR_vulkan_enable2` avec double-buffering asynchrone (fences) et **Compute Shader Vulkan GPU** (WGSL → SPIR-V via `naga`) assurant en une passe : conversion **BT.709 NV12→RGBA/BGRA**, dé-distorsion radiale bilinéaire (`k1`, `k2`, FOV), **amélioration d'image temps réel** (luminosité, contraste, gamma, netteté CAS-lite), **stabilisation horizon 2D CRSF** et support **Caméra 3D Stéréo Side-by-Side (`--stereo-sbs`, `EyeVisibility::LEFT` / `RIGHT`)**.
  - **Double couche OpenXR** : couche 0 vidéo (3 modes : **Dôme 140°** `Equirect2`, **Cylindre 140°** `Cylinder`, **Écran Plat** `Quad`) + couche 1 **OSD / Menu VR dédiée** (**supersamplée ≥ 1080p**, **courbée en Cylindre** `CompositionLayerCylinderKHR` face au regard avec repli Quad, taille réglable `--vr-osd-scale` dans le *sweet spot* des lentilles, ≤ 20 Hz) + **décalage position écran X/Y** (`--screen-offset-x-deg` / `--screen-offset-y-deg`) + **Mire de test** de calibration intégrée + bascule **Passthrough VR OpenXR** (`ALPHA_BLEND`) à chaud.
  - Bascule à chaud **Mode VR ON / OFF** et repli automatique en **Mode Bureau / Simulation** si aucun runtime OpenXR (Monado / SteamVR) n'est actif.
- **Suivi de Tête & Hub G29 Unifié (`src/nomad_elrs.rs`, `src/g29_bridge.rs`)** :
  - **`g29`** *(défaut)* : Envoi `$HT,<pan>,<tilt>,<roll>` vers `192.168.1.1:14552` (relais Radxa Zero 3W ➔ RP2350 `g29_crsf` sur **CH6–CH8**, avec recentrage auto à `500 ms` et zéro Wi-Fi).
  - **`msp`** : `MSPv2 SET_PTR (0x0383)` avec CRC8 DVB-S2 sur `10.0.0.1:14550` (voir [docs/nomad_backpack_flash.md](docs/nomad_backpack_flash.md)).
  - **`crsf`** : Trames `RC_CHANNELS_PACKED (0x16)` (11 bits `172..1811`).
  - **`mavlink`** : `MAVLink v1 RC_CHANNELS_OVERRIDE` + `HEARTBEAT` (ex. `elrs_txbp.local:14555`).
  - **Commandes volant G29 (`$G29` / `$G29_EVT`)** : Tare Head-Tracking (`Cross`/`PS`/`R3`), DVR (`Share`/`Circle`), OSD (`Triangle`), Projection VR (`Square`), Trim Pan/Tilt (`D-Pad`) et affichage rapport engagé / armement / pédales dans le HUD.
  - **Support Steam Controller & Haptique 25 Hz (`src/controller/`, bascule à chaud G29 ⇄ Steam Controller)** : Lecture Linux **HIDRAW Ibex `0x42`/`0x45` natif** (`28de:1302..1305` / Puck & Bluetooth, contournant le Lizard Mode) avec repli `evdev` (incluant D-Pad `ABS_HAT0X/Y` et stick gauche), lecture **batterie Steam Controller** (sysfs / BlueZ / UPower) + **batterie casque Steam Frame** dans l'OSD, **navigation simultanée dans le Menu VR avec G29 et Steam Controller** quelle que soit la source de conduite sélectionnée, boîte séquentielle `R/N/1/2/3`, sécurité d'armement (`View`/`Select`), injection `$SRC,EXT` / `$RC,...` à `100 Hz` vers la RP2350 et **retours haptiques natifs Output Report `0x80`** (armement, passages de rapports, ABS > 70 %, moteur/rugosité terrain CRSF `0x1E` + **alertes batterie critique & LQ < 50 %**).
- **Télémétrie, Auto-LiPo, GPS Home & OSD Vectoriel (`src/telemetry_osd/`)** :
  - Décodage unifié depuis UDP `14552` (`$CRSF,<HEX>`) **et/ou** UDP `14551` (MAVLink v1/v2 & CRSF avec CRC-16 / CRC-8 DVB-S2, GPS `0x02`, Flight Mode `0x21`).
  - **Auto-détection LiPo (`2S`–`6S`)** avec seuils par cellule, **verrouillage automatique du point Home GPS** au premier armement (≥ 6 sats) et **flèche directionnelle + distance Home** sur l'OSD.
- **Enregistreur DVR, Sous-titres `.srt` & Instant Replay 30 s (`src/dvr.rs`)** :
  - Conteneurs **`mkv`** ou **`mp4`** fragmenté, modes **`copy`** (flux natif H.264/H.265 0 % CPU) ou **`composited`** (encodeur matériel `v4l2h264enc`/`vah264enc` puis `x264enc`).
  - **Sous-titres télémétrie `.srt` automatiques** synchronisés à côté de chaque vidéo (VLC/MPV, 0 % coût d'encodage).
  - **Blackbox / Instant Replay 30 s** : pré-buffer circulaire RAM des 30 dernières secondes H.264/H.265 (calé sur image-clé IDR/IRAP) exportable en 1 clic (`⏮ Replay 30s`) avec son `.srt`.
- **Profils Véhicules & Persistance (`src/config.rs`)** : Préréglages intégrés (**WLToys 144010 2S**, **Crawler 3S**, **Buggy 4S**, **Aile FPV**) + sauvegarde TOML dans `~/.config/steamframe-fpv/profiles/*.toml` et persistance atomique `config.toml`.
- **Mises à jour in-app sans recompilation (`src/updater.rs`)** : Détection automatique discrète au démarrage et vérification manuelle dans **Réglages**, sélection du canal (**Stable `v*`** ou **Stable + Pré-versions `v*-beta`**), téléchargement du binaire précompilé GitHub Releases (`linux-aarch64` / `linux-x86_64`), vérification **SHA-256** (`SHA256SUMS.txt`) + en-tête ELF, remplacement atomique avec sauvegarde `.bak` (**rollback en 1 clic**) et redémarrage intégré.

---

## Interfaces Graphiques & Mode CLI

1. **GPUI (Interface unique GPU-accélérée)** (`src/ui/`) : Interface GPU-accélérée organisée en 4 onglets :
   - **`📹 Cockpit`** : Retour vidéo plein écran + bouton **`⏮ Replay 30s`** + accès rapide **`📋 Menu VR`** et **`🧪 Mire`** (mire de calibration sans allumer le véhicule) + bandeau HUD flottant activable/désactivable.
   - **`⚙️ Réglages`** : Profils véhicules & LiPo (`Auto 2S–6S`), VRX/UVC + **puissance TX VTX à chaud & température VTX**, presets réseau Nomad, Mock Manuel Pan/Tilt/Roll, projection VR & optique, **Image GPU / Horizon CRSF / 3D SBS / DMA-BUF**, vitesses CRSF, DVR et **Mises à jour in-app (Stable / Pré-versions)**.
   - **`📊 Télémétrie`** : Jauges CRSF Pan/Tilt/Roll, tension/cellule LiPo, GPS + distance/cap Home, métriques lien vidéo (`FPS`, `Jitter`, `Drops`, décodeur, DMA-BUF, Replay RAM).
   - **`📜 Logs`** : Console filtrable (`Tous`, `Warn / Erreurs`, `Erreurs seules`) synchronisée sans verrou avec `steamframe_fpv.log`.
2. **Menu Minimaliste VR dans le casque (OpenXR / Mode Gaming `--vr-only`)** :
   - Lancez `./launch_vr.sh` (ou ajoutez `steamframe-fpv-vr.desktop` en jeu non-Steam en Mode Gaming) pour démarrer directement en immersion OpenXR sans fenêtre 2D.
   - Ouverture et navigation **simultanées** via `Options`/`L3` + D-Pad/Croix/Rond (G29), `Menu`/`Start` + D-Pad/Stick/A/B (Steam Controller) ou `Menu`/`Y` + Stick/A/B (contrôleurs VR OpenXR natifs), quelle que soit la source de conduite sélectionnée.
   - Menu principal compact (`Profil`, `Source`, `Tare HT`, `Projection`, `Distance`, `OSD`, `DVR`, `Passthrough VR`, `Avancé >`, `Mise à jour (version + MAJ in-app)`, `Quitter l'App` avec double confirmation) + sous-menu Avancé (`Ancrage VR`, `Amorti`, `Position Y (H/B)`, `Position X (G/D)`, `Taille OSD`, `Mire de test`, `Suivi tête`, `k1`, `FOV`, `Plafond 3e vitesse`, `Vibrations SC`, `Alertes audio`, `Canal Radxa 5.8 GHz`, `Puissance VTX`).
3. **Mode Ligne de Commande (`--no-gui`)** : Exécution sans fenêtre graphique pour bancs de test ou usage embarqué.

---

## Deux modes de branchement USB (VRX Sphere Link)

### Option A : Port USB-C OTG Tout-en-un (`--usb-video-mode rndis`, défaut)
- **Câblage avec Splitter USB-C PD (Recommandé)** :
  1. **Sortie Host** du Splitter ➔ **Steam Frame** (1 seul câble USB-C : données `usb0` + charge PD 45W/65W).
  2. **Branche PD In** du Splitter ➔ Chargeur USB-C PD (ou convertisseur 24V ➔ PD).
  3. **Branche Data** du Splitter ➔ Port **USB-C OTG** de la Radxa Zero 3W (`192.168.1.1`).
  4. **RP2350 (`g29_crsf`)** reliée à la Radxa par UART (`GP4/GP5` à `460 800 bauds`) ou USB.
- **Configuration** :
  1. Cliquez sur **`⚡ Lancer setup_usb_rndis.sh`** (ou `scripts/setup_usb_rndis.sh`) pour configurer `usb0` (`192.168.1.10/24`).
  2. Déployez le relais Tout-en-un sur la Radxa (`./scripts/setup_radxa_g29_bridge.sh`) pour relayer `g29_crsf` et la télémétrie sur `192.168.1.1:14552` *(voir le [guide complet de câblage et de test sur PC](docs/unified_wired_setup_and_test.md))*.
  3. Choisissez votre **Canal 5.8 GHz** (`161` par défaut) et cliquez sur **`🔧 Config Canal par SSH`** pour configurer la Radxa (`192.168.1.1`).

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
  gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-libav \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libgl1-mesa-dev v4l-utils
```

### 1B. Dépendances sur Steam Frame (SteamOS / Arch Linux)
```bash
sudo steamos-readonly disable
sudo pacman -Sy --needed base-devel pkgconf rust cargo \
  gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav v4l-utils \
  openxr vulkan-icd-loader libxkbcommon libxkbcommon-x11 wayland
```

### 2. Installation rapide (sans recompilation via GitHub Releases)
Téléchargez l'archive précompilée correspondant à votre machine dans [GitHub Releases](https://github.com/bleackstorm/SteamFrame-FPV-Control-Center/releases) (`steamframe-fpv-v*-linux-aarch64.tar.gz` pour Steam Frame ou `linux-x86_64.tar.gz` pour PC Linux), extrayez-la puis lancez :
```bash
./install.sh     # installe les raccourcis Bureau + Mode VR (optionnel: ./install.sh --udev)
./launch.sh      # ou ./launch_vr.sh pour le Mode VR natif direct
```
Les mises à jour suivantes se font directement depuis l'onglet **⚙️ Réglages → Mises à jour** sans recompiler.

### 3. Compilation locale et Lancement
```bash
cargo build --release
./launch.sh
```
Le script [launch.sh](launch.sh) prépare `libxkbcommon-x11.so` si besoin, lance le binaire précompilé `./steamframe-fpv` s'il est présent à la racine (sinon compile et lance `./target/release/steamframe-fpv`) et transmet tous les arguments CLI.

---

## Options CLI principales (`./target/release/steamframe-fpv --help`)

| Option | Défaut | Description |
| --- | --- | --- |
| `--vr-only` | `false` | Mode VR natif direct sans fenêtre 2D GPUI (Mode Gaming SteamOS) |
| `--vr` | `false` | Active OpenXR dès le démarrage en Mode Bureau GPUI (désactivé par défaut hors `--vr-only`) |
| `--vr-passthrough` | `false` | Active le Passthrough VR (`ALPHA_BLEND`) dès le démarrage de la session OpenXR |
| `--no-gui` | `false` | Lance uniquement le moteur sans IHM |
| `--headless` | `false` | Désactive OpenXR (automatique en Mode Bureau GPUI sans `--vr`) |
| `--usb-video-mode` | `rndis` | Acquisition vidéo : `rndis` ou `uvc` |
| `--uvc-device` | `/dev/video0` | Périphérique V4L2 en mode `uvc` |
| `--usb-bind-ip` / `--video-udp-port` | `0.0.0.0` / `5600` | IP et port UDP d'écoute vidéo |
| `--codec` / `--stream-transport` | `h264` / `raw` | Codec (`h264`, `h265`) et transport (`raw`, `rtp`) |
| `--video-width` / `--video-height` | `1280` / `720` | Résolution cible de la swapchain / aperçu |
| `--projection-mode` | `dome` | Projection VR : `dome`, `cylinder`, `flat` |
| `--screen-offset-x-deg` / `--screen-offset-y-deg` | `0.0` / `0.0` | Décalage angulaire de l'écran VR (`-30°..+30°`, X = G/D, Y = Bas/Haut) |
| `--vr-osd-scale` | `0.78` | Échelle angulaire de la couche OSD VR (`0.55..1.00`, dans le *sweet spot* des lentilles) |
| `--camera-fov-deg` / `--lens-k1` / `--lens-k2` | `140.0` / `-0.14` / `0.03` | Paramètres optiques de dé-distorsion |
| `--head-tracking-enabled` | `false` | Active l'envoi UDP vers le Nomad au démarrage |
| `--ht-protocol` | `g29` | Protocole Head-Tracking : `g29` (pont unifié `$HT`), `msp`, `crsf`, `mavlink` |
| `--nomad-ip` / `--nomad-port` | `192.168.1.1` / `14552` | Cible UDP du pont unifié Radxa/G29 (`10.0.0.1:14550` pour Backpack AP) |
| `--g29-enabled` / `--g29-udp-port` | `true` / `14552` | Active la passerelle unifiée G29 + boutons + télémétrie `$CRSF` |
| `--control-source` | `g29` | Source de conduite active : `g29` (Volant Logitech G29) ou `steam` (Steam Controller) |
| `--controller-device` | *(auto)* | Chemin `evdev` explicite du Steam Controller (ex. `/dev/input/event28`, auto-détecté par défaut) |
| `--controller-expo` / `--controller-deadzone` | `0.25` / `0.08` | Expo cubique et zone morte du stick gauche du Steam Controller |
| `--controller-invert-steering` | `false` | Inverse le sens de direction du Steam Controller |
| `--controller-vibration` | `100` | Intensité des vibrations haptiques du Steam Controller (`0` = OFF, `1..=100%`, réglable à chaud dans l'IHM) |
| `--telemetry-enabled` / `--telemetry-udp-port` | `false` / `14551` | Active l'OSD et écoute MAVLink / CRSF |
| `--dvr-dir` / `--dvr-format` / `--dvr-mode` | `recordings` / `mkv` / `copy` | Dossier, conteneur (`mkv`, `mp4`) et mode (`copy`, `composited`) avec `.srt` auto |
| `--video-brightness` / `--video-contrast` / `--video-gamma` / `--video-sharpness` | `0.0` / `1.0` / `1.0` / `0.0` | Amélioration image temps réel sur Compute Shader GPU (CAS-lite) |
| `--horizon-stabilization` / `--stereo-sbs` / `--zero-copy-dmabuf` | `false` | Stabilisation roulis CRSF, caméra 3D Side-by-Side et import DMA-BUF zéro-copie |
| `--auto-check-updates` / `--update-include-prereleases` | `true` / `false` | Vérification discrète des mises à jour GitHub Releases au démarrage et inclusion des pré-versions (`v*-beta`) |
| `--log-file` | `steamframe_fpv.log` | Fichier de journalisation persistant |

---

## Tests, CI & Validation

Le dépôt intègre un pipeline **GitHub Actions** ([.github/workflows/ci.yml](.github/workflows/ci.yml)) vérifiant à chaque PR : `cargo clippy -- -D warnings`, `cargo test`, la syntaxe des scripts `bash`/`python` et la compilation `arduino-cli` du firmware RP2350.

```bash
# Analyse statique stricte + tests unitaires (78 tests workspace)
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Banc de validation complet OpenXR + Vulkan Compute + Head-Tracking (avec Monado simulé)
./scripts/test_openxr_pipeline.sh
./scripts/autonomous_openxr_test.sh
```

---

## Feuille de Route & Évolutions Futures

Le plan des prochaines évolutions dédiées à l'**expérience de pilotage VR & terrain** (profils véhicules dans le Menu VR, ancrage spatial `LOCAL`/amortissement, alertes audio et monitoring `wfb_rx` / thermique Radxa live) est documenté dans :
- [evolution/plan_experience_vr_terrain.md](evolution/plan_experience_vr_terrain.md)

---

## Contribuer & Licence

Les contributions (profils véhicules, support de nouveaux contrôleurs/VRX, portabilité, correctifs) sont les bienvenues ! Consultez [CONTRIBUTING.md](CONTRIBUTING.md) et [AGENTS.md](AGENTS.md) pour les conventions et la procédure de test.

Ce projet est distribué sous licence **GNU General Public License v3.0 (GPL-3.0)** — voir le fichier [LICENSE](LICENSE) pour plus de détails.
