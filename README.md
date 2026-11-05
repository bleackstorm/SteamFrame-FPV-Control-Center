# SteamFrame FPV (`steamframe-fpv`)

Application graphique et VR native **SteamOS (Linux ARM64)** pour le casque **Steam Frame**, conçue spécifiquement pour :
- **Récepteur Eachine Sphere Link VRX** : Carte **Radxa Zero 3W** (1 Go RAM + 32 Go MicroSD, image `runcam_wifilink_sdcard.img` / `OpenIPC sbc-groundstations` ou `RubyFPV`) avec adaptateur **RTL8812EU** (`5.8 GHz`, canal par défaut **`161`**, modes **`1080P@60FPS`**, **`1080P@90FPS`** et **`720P@120FPS`**).
- **Module RadioMaster Nomad** : Envoi du suivi de tête (**Head-Tracking Pan / Tilt / Roll**) à 120 Hz par **Wi-Fi UDP** au **Backpack ExpressLRS** du Nomad.

---

## Deux modes de branchement USB au choix (sélectionnables dans l'interface)

Comme le récepteur Eachine Sphere Link (Radxa Zero 3W) dispose d'une sortie **Mini-HDMI** et d'un port **USB-C OTG (5V)**, l'application supporte nativement les **deux méthodes** dans le panneau **`🔌 1. VRX Sphere Link (Radxa Zero 3W + 8812EU)`** :

### Option A : Via le port USB-C OTG de la Radxa Zero 3W (`Mode USB-C OTG RNDIS`)
- **Câblage** : Un simple câble USB-C entre le port **USB OTG** du VRX Sphere Link et le **Steam Frame** (alimente aussi la Radxa en 5V / 3.5W, ou utilisez une batterie 3S sur la prise DC 5.5x2.1mm).
- **Configuration en 2 clics dans l'interface** :
  1. Cliquez sur **`⚡ 1. Configurer l'interface usb0 (RNDIS)`** (attribue `192.168.1.10/24` au Steam Frame).
  2. Choisissez votre **Canal 5.8 GHz** (par défaut **`Canal 161`**) et votre profil (**`1080P@60`**, **`1080P@90`** ou **`720P@120`**) puis cliquez sur **`🔧 2. Appliquer Canal 161 sur la Radxa Zero 3W (SSH)`**.

### Option B : Via la sortie Mini-HDMI du VRX (`Mode Mini-HDMI -> Carte Capture USB-C UVC`)
- **Câblage** : Branchez le câble **Mini-HDMI** fourni avec le VRX sur une petite clé d'acquisition **HDMI vers USB-C UVC** (ex: MS2130 USB 3.0 1080p60 / 720p120) connectée au Steam Frame, et alimentez le VRX en 3S (prise DC 5.5x2.1mm).
- **Avantage** : **100 % Plug-and-Play** avec la carte MicroSD 32 Go préinstallée (`runcam_wifilink_sdcard.img` ou `RubyFPV`) sans aucune configuration réseau ! Sélectionnez simplement **`Mini-HDMI -> Carte Capture USB-C UVC (/dev/video0)`** dans le menu déroulant **`Mode Entrée USB`**.

---

## Compilation et Lancement (PC Ubuntu/Debian ou SteamOS)

### 1A. Installer les paquets requis sur votre PC actuel (Ubuntu / Debian)
```bash
sudo apt update && sudo apt install -y \
  build-essential pkg-config \
  libglib2.0-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-libav \
  libxkbcommon-dev libwayland-dev libgl1-mesa-dev v4l-utils
```

### 1B. Installer les paquets requis sur le Steam Frame (SteamOS / Arch Linux)
```bash
sudo steamos-readonly disable
sudo pacman -Sy --needed base-devel pkgconf rust cargo \
  gst-plugins-base gst-plugins-good gst-plugins-bad gst-libav v4l-utils \
  openxr vulkan-icd-loader libxkbcommon wayland
```

### 2. Compiler le projet
```bash
cd /home/bleack/projects/steamframe_fpv
cargo build --release
```

### 3. Lancer le Centre de Contrôle Graphique
```bash
./target/release/steamframe-fpv
```

---

## Contrôles disponibles dans l'interface graphique

- **`📶 Télémétrie & OSD : OFF / ON`** : Active ou coupe à chaud la télémétrie UDP (`14551`) et l'incrustation OSD (désactivée par défaut).
- **`Canal 5.8GHz (8812EU)`** : Préconfiguré sur le **Canal 161** (5805 MHz, défaut usine du Sphere Link), avec sélection rapide des canaux `149`, `153`, `157`, `165`, `36`, `40`, `44`, `48`.
- **`Profil Résolution VRX`** : Bascule rapide entre `1080P @ 60 FPS` (défaut usine), `1080P @ 90 FPS` et `720P @ 120 FPS` (latence 40–50 ms).
- **`🎯 Recentrer la tête (Tare)`** : Réinitialise le centre des servos Pan/Tilt/Roll envoyés en Wi-Fi au **RadioMaster Nomad**.
- **`📋 Journal de Diagnostic & Erreurs`** : Affiche et enregistre dans `steamframe_fpv.log` toutes les actions et erreurs éventuelles (GStreamer, USB, Wi-Fi Nomad, OpenXR).
- **`❌ Quitter l'application`** : Arrête proprement tous les threads et ferme l'application.
