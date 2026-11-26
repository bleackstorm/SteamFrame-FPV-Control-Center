# Plan d'Évolution Futur — Expérience de Pilotage VR & Terrain

Ce document détaille la feuille de route technique pour le prochain chantier **Expérience VR & Terrain** de `steamframe-fpv`.

---

## 1. Changement de Profil Véhicule dans le Menu VR

### Objectif
Permettre au pilote de basculer entre ses profils véhicules (**Crawler 3S**, **Buggy 4S**, **Aile FPV**, ou profils personnalisés de `~/.config/steamframe-fpv/profiles/*.toml`) directement dans le casque (mode `--vr-only` sur SteamOS), sans retirer le casque ni passer par la fenêtre GPUI.

### Conception technique
- **Modules impactés** :
  - `src/engine/vr_menu.rs` : ajouter une entrée `Profil Véhicule` dans `VrMenuPage::Main` (ou en tête de `VrMenuPage::Advanced`) et un champ `profile_names: Vec<String>` / `profile_idx: usize` rafraîchi à l'ouverture du menu via `VehicleProfile::list_all()`.
  - `src/engine/control_handle.rs` / `src/engine/mod.rs` : brancher l'action gauche/droite (sélection) et `Confirm` (application à chaud) sur `EngineControlHandle::apply_vehicle_profile(&profile)`, qui met à jour de façon atomique : source de contrôle, boîte séquentielle (`gaz_avant_min`, `gear_1..3_max`, `gear_reverse_max`), optique (`projection_mode`, `camera_fov_deg`, `lens_k1`, `screen_distance_m`), nombre de cellules LiPo (`battery_cells`) et persiste `config.toml`.
  - `src/telemetry_osd/osd.rs` : afficher le nom du profil courant dans le rendu du menu VR et déclencher un toast vert (`PROFIL : BUGGY 4S`).
- **Sécurité** : bloquer le changement de profil si le véhicule est **armé** (`armed == true`), avec message toast `DÉSARMER AVANT PROFIL` et retour haptique d'avertissement.

---

## 2. Mode Head-Locked (`VIEW`) vs World-Locked (`LOCAL`) avec Recentrage & Amortissement

### Objectif
Offrir le choix entre :
- **`VIEW` (Head-Locked, défaut actuel)** : l'écran vidéo et l'OSD suivent instantanément la tête (idéal en pilotage dynamique).
- **`LOCAL` (World-Locked / Ancrage spatial)** : l'écran vidéo reste ancré dans l'espace face au pilote à l'instant de la tare/recentrage, avec une **inertie douce (SLERP / amortissement anti-cinétose)** optionnelle sur la couche OSD afin d'éviter la fatigue visuelle sur terrain cassant.

### Conception technique
- **Modules impactés** :
  - `src/config.rs` : ajouter `vr_lock_mode: String` (`"head"` | `"world"` | `"smooth"`) et `vr_hud_smoothing: f32` (`0.0..=1.0`), persistés dans `config.toml`.
  - `src/engine/xr_session.rs` :
    - En mode `world` : soumettre la couche vidéo dans `vk_xr.local_space` avec la pose capturée lors du dernier `Tare / Recentrage` (yaw uniquement, pour garder l'horizon de niveau).
    - En mode `smooth` : appliquer un filtre passe-bas quaternion (`Quat::slerp`) entre la pose courante et la pose filtrée sur la couche vidéo ou OSD.
  - `src/engine/vr_menu.rs` & `src/ui/settings/` : raccourci de bascule + bouton `Recentrage Espace` lié au bouton `Tare HT`.

---

## 3. Audio Retour, Bips d'Alerte & Synthèse Vocale dans le Casque

### Objectif
Compléter l'OSD visuel et les vibrations haptiques du Steam Controller par un retour audio non intrusif dans le casque Steam Frame (PipeWire / PulseAudio), afin que le pilote garde les yeux sur la trajectoire lors des événements critiques.

### Événements sonores prioritaires
| Événement | Signal audio recommandé | Anti-spam (cooldown) |
| --- | --- | --- |
| Batterie critique (`< crit_cell_v`) | Double bip grave (440 Hz → 330 Hz) ou voix *"Batterie critique"* | 5 s |
| Batterie faible (`< warn_cell_v`) | Bip simple doux (660 Hz) | 15 s |
| Perte / dégradation lien radio (`LQ < 50%`) | Triple tic aigu rapide (1200 Hz) | 3 s |
| Armement / Désarmement | Mélodie montante / descendante 2 tons | immédiat |
| Démarrage / Arrêt DVR ou Instant Replay | Clic obturateur synthétisé | immédiat |
| Changement de rapport (`R/N/1/2/3`) | Bip court optionnel (désactivé par défaut) | immédiat |

### Conception technique
- **Approche légère recommandée (zéro dépendance lourde)** :
  - Synthétiseur PCM sinusoïdal/enveloppe ADSR en Rust pur (~120 lignes dans `src/audio_alerts.rs`) poussé sur un mini pipeline GStreamer `appsrc ! audio/x-raw,format=S16LE,rate=44100,channels=1 ! autoaudiosink` (GStreamer est déjà lié !).
  - Option voix : lecture de courts échantillons `.wav` embarqués ou génération optionnelle via `espeak-ng` / `piper` en tâche de fond non bloquante.
  - Contrôle volume (`audio_alerts_enabled`, `audio_volume_pct`) dans `AppConfig`, GPUI et Menu VR.

---

## 4. Monitoring Radxa VRX Live (`wfb_rx` & Température SoC)

### Objectif
Afficher en temps réel la santé de la liaison vidéo radio WFB-ng et du récepteur Radxa Zero 3W (RSSI par antenne RTL8812EU, paquets FEC réparés/perdus, débit vidéo, température CPU/Wi-Fi du SoC) directement dans l'onglet **Télémétrie** et en bandeau compact sur l'OSD VR.

### Conception technique
- **Côté Radxa Zero 3W** (`scripts/radxa_g29_relay.py` ou démon dédié) :
  - Consommer le flux JSON/msgpack de `wfb_rx` (port API stats local `8003` sur OpenIPC/RubyFPV) et lire `/sys/class/thermal/thermal_zone0/temp`.
  - Publier un paquet UDP compact (`$VRX,<temp_c>,<rssi_a>,<rssi_b>,<fec_rec>,<fec_lost>,<kbps>\n`) à 2 Hz vers le Steam Frame sur le port unifié `14552` (aucun nouveau port à ouvrir, compatible tunnel USB RNDIS).
- **Côté SteamFrame FPV** :
  - Étendre `src/g29_bridge.rs` pour parser `$VRX,...` dans une structure `VrxLinkStats` partagée dans `EngineSharedState`.
  - Afficher une carte **VRX Radxa / WFB-ng** dans `src/ui/telemetry.rs` (température avec seuil d'alerte ≥ 75 °C, RSSI antenne 1/2, compteur FEC perdu) et ajouter une ligne optionnelle sur l'OSD VR.

---

## Ordre d'implémentation suggéré

1. **Lot 5A** : Profils véhicules dans le Menu VR + Mode Head/World-Locked (`VIEW`/`LOCAL`).
2. **Lot 5B** : Bips d'alerte audio via GStreamer `appsrc ! autoaudiosink` (sans nouvelle dépendance Cargo).
3. **Lot 5C** : Télémétrie `$VRX` temps réel depuis la Radxa Zero 3W (`wfb_rx` + thermique SoC).
