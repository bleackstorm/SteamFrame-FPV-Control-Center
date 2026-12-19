# Migration OpenIPC (`wfb-ng`) — Radxa Zero 3W + RunCam WiFiLink 2

Synthèse de la migration depuis RubyFPV 11.7 vers **OpenIPC (`wfb-ng` + `majestic`)** et des optimisations basse latence validées le 2026-12-06.

## 1. Résumé des performances mesurées
- **Flux live** : `1280x720 @ 120 fps` (`119,3 FPS` effectifs), H.265 RTP (PT=97), `8192 kbps`, canal `161` (20 MHz, RTL8812EU, `mcs_index: 3`, `fec 4/6`).
- **Pipeline GStreamer (`GST_TRACERS=latency`)** : **`0,40 ms`** total (`rtph265depay` `0,03 ms` + `h265parse` `0,05 ms` + `vah265dec` `0,29 ms`).
- **Latence *glass-to-glass*** : **~70 ms** en Mode Bureau GPUI (`VR OFF`, `PC 7,0 ms`, moteur `3,1 ms`) — en baisse depuis ~100 ms initiaux puis ~80 ms avant tuning radio `MCS 3 / FEC 4-6`.
- **Note PyroWave** : le codec Steam PyroWave (ondelettes Vulkan 1.3 *intra-only*, 100–500 Mbps) n'est pas adapté au lien radio FPV 5.8 GHz (4–25 Mbps, encodeur matériel H.264/H.265 côté VTX). Il n'aurait d'intérêt qu'en streaming PC ➔ Steam Frame via Steam Remote Play.

---

## 2. Optimisations `steamframe-fpv` (Rust / GStreamer)
- **`src/video_usb.rs`** :
  - Suppression de `rtpjitterbuffer` en mode RTP sur le lien filaire USB-C NCM/RNDIS local (`RTT < 2 ms`, sans réordonnancement), permettant à `rtph264depay`/`rtph265depay` de libérer chaque AU dès le bit Marker RTP (`M=1`).
  - Suppression de la contrainte `payload=96` dans les caps RTP pour accepter aussi **PT=97** (utilisé par OpenIPC Majestic en H.265).
  - Ajout de `qos=false` sur tous les décodeurs (`v4l2*`, `va*`, `vaapi*`, `avdec_*`) pour éviter les drops QoS sur rafales radio.
- **`src/config.rs`** : `zero_copy_dmabuf` activé par défaut (avec repli automatique NV12 CPU si nécessaire).
- **`src/engine/radxa_ssh.rs`** : support de `/etc/wfb.conf` en plus de `/etc/wifibroadcast.cfg` pour le changement de canal SSH depuis le Menu VR.

---

## 3. Configuration RunCam WiFiLink 2 (VTX)
- **Firmware** : `WiFiLink2_OpenIPC_V3.1` (`BUILD_OPTION=fpv`, `OPENIPC_VERSION=2.5.09.17`), flashé en Ethernet (`192.168.1.10`, mot de passe `12345`) via :
  ```sh
  sysupgrade --kernel=/tmp/WiFiLink-part0.bin --rootfs=/tmp/WiFiLink-part1.bin -n -z
  ```
- **`/etc/majestic.yaml`** *(sauvegarde dans `/etc/majestic.yaml.bak`)* :
  - `video0` : `codec: h265`, `size: 1280x720`, `fps: 120`, `bitrate: 8192`, `rcMode: cbr`, `gopSize: 0.5` *(ne pas activer `sliceUnits: 4` en H.265 120 fps sur `ssc338q`, cela sature la file de paquets)*.
  - `jpeg.enabled: false`, `rtsp.enabled: false`, `audio.enabled: false`.
- **`/etc/wfb.yaml` & `/etc/user.ini`** :
  - `telemetry.router: mavlink` (`protocol=mavlink`) pour désactiver `msposd` (supprime le texte rouge `Waiting for data on /dev/ttyS2`).
  - Canal `161`, largeur `20 MHz`, `mcs_index: 3`, `fec_k: 4`, `fec_n: 6`, `ldpc: 0`, `stbc: 0` (`ldpc: 1` non supporté par le driver `8812eu` embarqué sur WiFiLink 2 V3.1).
  - `txpower: 1` pour les tests sur bureau (éviter de monter la puissance sans flux d'air / à courte distance ; passer à `25–40` sur le terrain).

---

## 4. Configuration Radxa Zero 3W (VRX)
- **Image** : `OpenIPC/sbc-groundstations` **Release 26.8** (`radxa_zero3_sdcard.img`) sur MicroSD 128 Go *(carte SD RubyFPV 11.7 conservée intacte en secours)*.
- **Overlay Buildroot (`/dev/sdc2`, racine `/root`)** :
  - `/etc/init.d/S45usb_gadget` : lance `/usr/sbin/gadget` au boot pour activer automatiquement `usb0` (USB NCM) sans shunter PIN 13.
  - `/etc/network/interfaces.d/usb0` + `/etc/udhcpd_usb0.conf` : `usb0` sur `192.168.1.1/24`, DHCP `192.168.1.10..20`.
  - `/etc/wifibroadcast.cfg` : canal `161`, 20 MHz, `[gs_video] peer = 'connect://192.168.1.10:5600'`, `[gs_mavlink] peer = 'connect://192.168.1.10:14551'`.
  - `/etc/init.d/S99pixelpilot` : désactivé (`exit 0`) pour libérer le CPU en mode USB-C.
  - `/etc/init.d/S95g29_relay` : charge l'overlay ConfigFS `/usr/local/lib/rk3568-uart9-m1.dtbo` (active `/dev/ttyS9` sur Pin 21 TX / Pin 24 RX sans modifier le `squashfs`) puis lance `/usr/local/bin/radxa_g29_relay.py` (pont RP2350 + télémétrie `$VRX` `wfb_rx`/thermique sur UDP `14552`). Déployable en une commande via `./scripts/setup_radxa_openipc_uart9.sh`.
  - Clé SSH publique installée dans `/root/.ssh/authorized_keys`.

## 5. Commande de lancement & mesures Steam Frame ARM64
- **Lancement** :
  ```bash
  ./scripts/setup_usb_rndis.sh
  ./launch_vr.sh --codec h265 --stream-transport rtp
  ```
- **Mesures validées sur Steam Frame ARM64** (`720p120 H.265`, `8 212 kbps`, hub USB 5V coupé -> `enu1u4` `cdc_ncm`) :
  - Pipeline GStreamer `v4l2h265dec` + `udpsrc do-timestamp=true` : **`1,15 ms`** médiane (`rtph265depay` `0,043 ms`, `h265parse` `0,074 ms`, `v4l2h265dec` `0,944 ms`, `0` warning `Too old frames`).
  - Relais Radxa UDP (`$PING`/`$PONG`, `uart_ok=1`) : **`3,14 ms`** RTT médian (~`1,5 ms` aller simple).
