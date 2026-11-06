# Rapport d'Avancement & Contexte Technique — Projet `steamframe-fpv`

> **Emplacement du projet :** `/home/bleack/projects/steamframe_fpv/`  
> **Usage de ce fichier :** Fournissez ce fichier (`rapport.md`) au début d'une nouvelle conversation pour reprendre immédiatement le développement avec tout le contexte matériel et logiciel.

---

## 1. Objectif du Projet

Développer une application native en **Rust** (avec interface graphique de monitoring et moteur VR OpenXR/Vulkan) permettant de :
1. **Recevoir le flux vidéo en USB** depuis le récepteur **Eachine Sphere Link VRX** et l'afficher en basse latence dans le casque **Steam Frame** (ou dans la fenêtre de monitoring sur PC).
2. **Lire les mouvements de la tête (Head-Tracking Pan / Tilt / Roll)** sur l'IMU du casque Steam Frame via **OpenXR** (ou les simuler depuis l'interface sur PC) et les envoyer par **Wi-Fi UDP** au module **RadioMaster Nomad** (Backpack ExpressLRS) pour piloter une nacelle 3 axes sur le drone/avion.
3. **Monitorer, configurer et diagnostiquer les erreurs** depuis une interface graphique complète (`egui` / `eframe`) avec journalisation persistante (`steamframe_fpv.log`).

---

## 2. Caractéristiques du Matériel Utilisé

### A. Casque VR : Valve Steam Frame
- **OS** : SteamOS (Arch Linux ARM64, KDE Plasma, Wayland).
- **SoC** : Qualcomm Snapdragon 8 Gen 3 (ARM64), 16 Go RAM.
- **Affichage** : Dual LCD `2160 × 2160` par œil, 72–120 Hz (144 Hz expérimental), lentilles Pancake (~110° FOV).
- **API VR** : OpenXR natif + Vulkan (`XR_KHR_vulkan_enable2`, `XR_KHR_composition_layer_equirect2`, `XR_KHR_composition_layer_cylinder`).

### B. Récepteur Vidéo (VRX) : Eachine Sphere Link
- **Carte SBC** : **Radxa Zero 3W** (1 Go RAM + carte MicroSD 32 Go).
- **Puce radio 5.8 GHz** : **RTL8812EU** (jusqu'à 800 mW, protocole `wfb-ng`).
- **Firmware** : `OpenIPC/sbc-groundstations` (`runcam_wifilink_sdcard.img`) et compatible `RubyFPV`.
- **Paramètres par défaut d'usine** : **Canal `161` (5805 MHz)**, résolution **`1080P @ 60 FPS`**.
- **Modes supportés** : `1080P @ 60 FPS`, `1080P @ 90 FPS`, `720P @ 120 FPS` (latence 40 à 50 ms).
- **Connectique** : Sortie `Mini-HDMI`, port `USB-C OTG (5V / ~3.5W)`, alimentation `DC 5.5×2.1 mm` (7–26V, 3S recommandé).

### C. Module Radio Émetteur : RadioMaster Nomad
- **Architecture** : Module ExpressLRS Gemini Xrossband (Double bande 2.4 GHz / 868–900 MHz).
- **Backpack Wi-Fi** : Puce secondaire **ESP32-C3** dédiée au **TX Backpack ExpressLRS** (Point d'accès Wi-Fi `10.0.0.1` par défaut).
- **Protocoles Head-Tracking supportés** :
  - **MSPv2 `MSP_ELRS_BACKPACK_SET_PTR` (`0x0383`)** : Envoie 3 entiers `u16` (`Pan`, `Tilt`, `Roll` aux bornes CRSF `172..1811`, neutre `992`) avec CRC8 DVB-S2 (`0xD5`).
  - **CRSF `RC_CHANNELS_PACKED` (`0x16`)** : Trame CRSF 26 octets empaquetant 16 canaux de 11 bits.

### D. Poste de Développement / Test Actuel
- **OS** : **Ubuntu 26.04.1 LTS (x86_64)** utilisé pour compiler et tester le récepteur VRX en USB et l'envoi Wi-Fi vers le Nomad avant déploiement sur le Steam Frame.

---

## 3. Historique de ce qui a été réalisé dans cette conversation

1. **Moteur VR OpenXR + Vulkan (`src/vulkan_xr.rs`)** :
   - Initialisation dynamique d'OpenXR (`features = ["loaded"]` dans `Cargo.toml` pour compiler et tourner sur PC même sans SteamVR installé).
   - Création du `XrSwapchain` Vulkan et transfert DMA haute vitesse via un *Staging Buffer* (`HOST_VISIBLE | HOST_COHERENT`).
2. **Projection Dôme 140° & Dé-distorsion Optique (`src/dome_projection.rs`)** :
   - Support des couches OpenXR **`Dome140` (`XrCompositionLayerEquirect2KHR`)**, **`Cylinder140` (`XrCompositionLayerCylinderKHR`)** et **`FlatQuad` (`XrCompositionLayerQuad`)** verrouillées sur `view_space`.
   - Précalcul d'une table de correspondance (`DomeWarpLut`, paramètres `lens_k1 = -0.14`, `lens_k2 = 0.03`, `camera_fov_deg = 140.0`) pour corriger la distorsion en barillet de la lentille M12 140° du Sphere Link.
3. **Réception Vidéo USB Bimode pour la Radxa Zero 3W (`src/video_usb.rs`)** :
   - **Mode 1 (`rndis`)** : Réception du flux RTP H.265/H.264 via le port USB-C OTG (`udpsrc port=5600`).
   - **Mode 2 (`uvc`)** : Réception directe depuis la sortie Mini-HDMI de la Radxa via une carte de capture HDMI $\rightarrow$ USB-C UVC (`v4l2src device=/dev/video0`), 100 % Plug-and-Play avec la carte SD d'origine.
   - Surveillance active du Bus GStreamer pour capturer et logger toutes les erreurs de décodage ou de réseau.
   - Génération d'une mire d'attente FPV animée tant qu'aucun flux vidéo n'est reçu.
4. **Suivi de Tête Wi-Fi vers RadioMaster Nomad (`src/nomad_elrs.rs`)** :
   - Lecture du quaternion absolu de la tête dans `local_space`, calcul des angles relatifs (Tare / Recentrage), conversion en valeurs CRSF 11 bits (`172..1811`) et envoi UDP non-bloquant (port `14550`).
5. **Télémétrie & OSD Optionnels avec Bouton ON/OFF à Chaud (`src/telemetry_osd.rs` & `src/engine.rs`)** :
   - Décodeur automatique UDP (`port 14551`) reconnaissant **MAVLink v1 (`0xFE`)**, **MAVLink v2 (`0xFD`)** et **CRSF (`0xC8`/`0xEA`/`0xEE`)**.
   - Rendu HUD OSD : Tension/Courant/`%` Batterie, `LQ %` & `RSSI dBm`, Vitesse, Altitude, Vario, **Horizon Artificiel** et **Radar Nacelle Pan/Tilt**.
   - **Optionnel (OFF par défaut)** : Pilotable en temps réel via un bouton **`📶 Télémétrie & OSD : ON / OFF`** dans l'interface qui ouvre ou ferme dynamiquement le socket UDP `14551`.
6. **Interface Graphique de Monitoring & Diagnostic (`src/gui.rs`, `src/engine.rs`, `src/logger.rs`)** :
   - **Bascule automatique en Mode Bureau** si aucun casque OpenXR n'est actif (permet de tester la vidéo USB et les servos du Nomad avec des curseurs sur le PC Ubuntu).
   - **Réglages dédiés Radxa Zero 3W (`8812EU`)** : Choix du canal 5.8 GHz (`Canal 161` par défaut), du profil vidéo (`1080p60`, `1080p90`, `720p120`), bouton de configuration `usb0` et bouton d'application du canal en SSH.
   - **Panneau de logs d'erreurs** en bas de la fenêtre + sauvegarde dans `steamframe_fpv.log`.

---

## 4. Arborescence des Fichiers (`/home/bleack/projects/steamframe_fpv/`)

```text
/home/bleack/projects/steamframe_fpv/
├── Cargo.toml                             # Dépendances Rust (eframe, openxr loaded, ash, gstreamer, glam, clap, chrono)
├── README.md                              # Documentation utilisateur et guide d'installation
├── rapport.md                             # Ce rapport d'historique et de contexte
├── scripts/
│   ├── setup_usb_rndis.sh                 # Diagnostic lsusb et configuration de l'interface usb0 / enx* en 192.168.1.10/24
│   └── enable_radxa_sdcard_usb_rtp.sh     # Script à lancer sur la carte MicroSD 32 Go de la Radxa pour activer USB RNDIS + RTP
└── src/
    ├── main.rs                            # Point d'entrée (lance la GUI eframe ou le mode --no-gui)
    ├── config.rs                          # Structure AppConfig (arguments CLI et valeurs par défaut)
    ├── logger.rs                          # Logger thread-safe GuiLogger + écriture dans steamframe_fpv.log
    ├── engine.rs                          # Superviseur FpvEngineController (threads Vidéo, Télémétrie ON/OFF, OpenXR & Mode Bureau)
    ├── gui.rs                             # Interface graphique SteamFrameGuiApp (contrôles, aperçu vidéo, jauges, logs)
    ├── video_usb.rs                       # Pipelines GStreamer (Mode RNDIS RTP H.265/H.264 & Mode UVC /dev/video0)
    ├── dome_projection.rs                 # Modes Dome140/Cylinder140/FlatQuad & LUT de dé-distorsion optique (DomeWarpLut)
    ├── telemetry_osd.rs                   # Récepteur UDP MAVLink/CRSF & moteur de dessin OSD (OsdOverlay)
    ├── nomad_elrs.rs                      # Encodage Head-Tracking MSPv2 (0x0383) & CRSF (0x16) vers RadioMaster Nomad
    └── vulkan_xr.rs                       # Contexte Vulkan + Swapchain OpenXR (VulkanXrContext)
```

---

## 5. Commandes Rapides pour Reprendre

### Compiler et lancer l'interface sur le PC Ubuntu actuel :
```bash
cd /home/bleack/projects/steamframe_fpv
cargo run --release
```

### Liaison USB-C OTG Directe avec la Radxa Zero 3W (Ruby FPV v11.8) :
1. **Liaison physique & réseau :** Câble USB-C branché sur le port OTG de la Radxa. Interface PC configurée en `192.168.1.10/24`, Radxa en `192.168.1.1/24` (ping < 0.6 ms, SSH sans mot de passe).
2. **Découverte de l'architecture Ruby FPV :**
   - Le transfert vidéo vers l'hôte USB (`video_usb: 1 5600 1024`) n'est **PAS du RTP**, mais un flux **H.264 Annex-B brut** (unités NAL `00 00 01` découpées en paquets UDP de 1024 octets).
   - Le profil caméra (Eachine Sphere Link IMX415) émet en **H.264 1280x720 @ 60 FPS**.
   - `video_eth` était initialement actif sur le même port 5600 en mode RTS (trames radio chiffrées/fragmentées), provoquant un entrelacement corrompant le flux. Il a été désactivé (`video_eth: 0 5601 1024`).
3. **Pipeline GStreamer Ultra-Basse Latence (Zéro-Lag FPV) :**
   - Élimination de `decodebin` / `vah264dec` qui provoquait des erreurs `invalid video buffer received` et accumulait plusieurs trames de buffer de référence (DPB).
   - Utilisation du décodeur direct `avdec_h264 max-threads=1 discard-corrupted-frames=true` (décodage par tranche sans retard de bufferisation de trames).
   - Réduction du buffer de socket UDP de 4 Mo à 512 Ko (`buffer-size=524288`) pour éliminer tout arriéré historique de paquets (fini les secondes de retard !).
   - Passage de la résolution cible au format natif de la caméra **1280×720** (suppression de l'upscaling CPU `videoscale` et division par plus de 2 des transferts mémoire RGBA).
   - Rafraîchissement graphique réactif dans l'UI (`ctx.request_repaint()` immédiat dès l'arrivée d'une nouvelle trame).
4. **Validation :**
   - Aucune erreur GStreamer, flux fluide et synchrone en temps réel (`[USB Vidéo] Première image reçue depuis le VRX Sphere Link (1280x720) !`).

---

## 7. Validation Complète OpenXR en Autonomie (Branche `feat/openxr-testing`)

Un banc d'essai autonome complet (`scripts/autonomous_openxr_test.sh`) a été développé et exécuté avec succès :

1. **Intégration OpenXR & Monado :**
   - Paquets Ubuntu installés : `libopenxr-loader1`, `libopenxr-dev`, `libopenxr-utils`, `libopenxr1-monado`, `monado-service`.
   - Script de lancement simulé : `scripts/start_monado_simulated.sh` (composant `dummy`, `XRT_DEBUG_GUI=1`).
   - Négociation Vulkan : Contexte Vulkan créé via `XR_KHR_vulkan_enable2` (`VK_SUCCESS`) et cycle de vie complet de session jusqu'à `FOCUSED`.

2. **Validation des 3 Modes de Projection VR :**
   - **`dome` (Equirect2 140°)** : Couche `XR_KHR_composition_layer_equirect2` avec dé-distorsion optique M12 active.
   - **`cylinder` (Cylindre 140°)** : Couche `XR_KHR_composition_layer_cylinder`.
   - **`flat` (Quad)** : Couche `XR_KHR_composition_layer_quad`.

3. **Optimisation Majeure Dé-distorsion Optique (`src/dome_projection.rs`) :**
   - Remplacement du mapping par octets (`Vec<usize>`) par un mapping direct de pixels 32 bits (`Vec<u32>`) avec conversion zéro-copie (`align_to::<u32>`).
   - Empreinte mémoire de la LUT divisée par 2 (de 7.37 Mo à 3.68 Mo).
   - Temps d'exécution par trame 1280×720 mesuré à **1.03 ms** en mode Release (compatible avec un framerate supérieur à 200 FPS).

4. **Validation du Head-Tracking OpenXR vers RadioMaster Nomad :**
   - Simulateur récepteur créé : `scripts/mock_nomad_receiver.py` (écoute UDP :14550).
   - Les quaternions lus sur `view_space.locate(&local_space)` dans OpenXR sont convertis en temps réel.
   - **Protocole MSPv2 (`0x0383`)** : 121 trames reçues en 2 secondes, CRC8 DVB-S2 (polynôme 0xD5) 100% conforme.
   - **Protocole CRSF (`0x16`)** : 130 trames reçues avec encodage des 16 canaux 11 bits.

5. **Injection Vidéo Réelle dans la Swapchain :**
   - Testé avec succès en mode UVC (`/dev/video0`) : `[USB Vidéo] Première image reçue depuis le VRX Sphere Link (1280x720) !` injectée dans la texture VR.

Commande de re-test automatique à tout moment :
```bash
./scripts/autonomous_openxr_test.sh
```

- Observer le flux vidéo en direct dans la fenêtre de monitoring (`cargo run --release`).
- Tester l'envoi des trames `MSP_ELRS_BACKPACK_SET_PTR` (`0x0383`) vers le module **RadioMaster Nomad** avec les curseurs de simulation de l'interface graphique.
- Ajouter l'enregistrement vidéo DVR (`.mp4` / `.mkv`) en un clic dans l'interface graphique.
- Compiler le binaire ARM64 final sur le **Steam Frame** et ajuster le profil de dé-distorsion (`lens_k1`, `lens_k2`) dans le casque.
