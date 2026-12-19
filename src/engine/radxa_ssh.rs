use crate::engine::vr_menu::VrMenuState;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

/// IP par défaut du VTX OpenIPC (RunCam WiFiLink 2) via le tunnel IP `wfb-ng` (`gs-wfb`).
pub const VTX_TUNNEL_IP: &str = "10.5.0.10";

/// Mode de puissance d'émission du VTX OpenIPC (à chaud uniquement, ou Adaptive Link `AUTO`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VtxTxPowerMode {
    Auto,
    Manual(u8),
}

impl Default for VtxTxPowerMode {
    fn default() -> Self {
        Self::Manual(15)
    }
}

impl VtxTxPowerMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Manual(1) => "1 (BUR)",
            Self::Manual(15) => "15 (APP)",
            Self::Manual(25) => "25",
            Self::Manual(35) => "35",
            Self::Manual(45) => "45",
            Self::Manual(55) => "55 (MAX)",
            Self::Manual(_) => "MANUEL",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Auto => "AUTO",
            Self::Manual(1) => "1 • Bureau",
            Self::Manual(15) => "15 • Appart",
            Self::Manual(25) => "25",
            Self::Manual(35) => "35",
            Self::Manual(45) => "45",
            Self::Manual(55) => "55 • Max",
            Self::Manual(_) => "Manuel",
        }
    }
}

/// Paliers de puissance VTX disponibles (échelle RTL8812EU : `txpower * 50 mBm`, appliqué à chaud).
pub const VTX_TX_POWER_PRESETS: &[VtxTxPowerMode] = &[
    VtxTxPowerMode::Auto,
    VtxTxPowerMode::Manual(1),
    VtxTxPowerMode::Manual(15),
    VtxTxPowerMode::Manual(25),
    VtxTxPowerMode::Manual(35),
    VtxTxPowerMode::Manual(45),
    VtxTxPowerMode::Manual(55),
];

/// Exécute de façon synchrone la mise à jour du canal 5.8 GHz sur la Radxa Zero 3W via SSH sécurisé.
pub fn apply_radxa_wifi_channel_ssh(ch: u16, ip: std::net::IpAddr) -> std::result::Result<(), String> {
    // Vérifie qu'au moins la mise à jour config ou `iw` réussit (exit != 0 si tout échoue)
    let remote_cmd = format!(
        "ok=0; \
         if [ -f /etc/wifibroadcast.cfg ]; then sed -i 's/^wifi_channel.*/wifi_channel = {ch}/' /etc/wifibroadcast.cfg && ok=1; fi; \
         if [ -f /etc/wfb.conf ]; then sed -i 's/^channel=.*/channel={ch}/' /etc/wfb.conf && ok=1; fi; \
         for iface in wlan0 wlx*; do if [ -d \"/sys/class/net/$iface\" ]; then iw dev \"$iface\" set channel {ch} HT20 2>/dev/null && ok=1; fi; done; \
         [ \"$ok\" -eq 1 ]"
    );

    let res = std::process::Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=2",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "--",
            &format!("root@{}", ip),
            &remote_cmd,
        ])
        .output();

    match res {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "exit={}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => Err(format!("erreur exécution ssh: {}", e)),
    }
}

/// Applique à chaud la puissance d'émission (`iw wlan0 set txpower fixed ...`) ou le mode `AUTO`
/// (`alink_drone`) sur le VTX OpenIPC (`10.5.0.10`) en rebondissant via la Radxa Zero 3W.
/// Ne modifie pas `/etc/wfb.yaml` afin de garantir un redémarrage à puissance sûre sur bureau.
pub fn apply_vtx_txpower_ssh(
    mode: VtxTxPowerMode,
    radxa_ip: std::net::IpAddr,
) -> std::result::Result<(), String> {
    let vtx_cmd = match mode {
        VtxTxPowerMode::Auto => {
            "killall alink_drone 2>/dev/null || true; \
             if [ -f /etc/alink.conf ]; then sed -i 's/^power_level_0_to_4=0$/power_level_0_to_4=3/' /etc/alink.conf; fi; \
             nohup /usr/bin/alink_drone >/dev/null 2>&1 </dev/null & \
             sleep 0.2; pidof alink_drone >/dev/null"
                .to_string()
        }
        VtxTxPowerMode::Manual(pwr) => {
            let clamped = pwr.clamp(1, 58) as u32;
            let mbm = clamped * 50;
            format!(
                "killall alink_drone 2>/dev/null || true; \
                 iw wlan0 set txpower fixed {mbm}"
            )
        }
    };

    let radxa_hop_cmd = format!(
        "ssh -o BatchMode=yes -o ConnectTimeout=2 -o StrictHostKeyChecking=no root@{VTX_TUNNEL_IP} '{vtx_cmd}'"
    );

    let res = std::process::Command::new("ssh")
        .args([
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=3",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "--",
            &format!("root@{}", radxa_ip),
            &radxa_hop_cmd,
        ])
        .output();

    match res {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "exit={}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )),
        Err(e) => Err(format!("erreur exécution ssh: {}", e)),
    }
}

/// Lance en arrière-plan la mise à jour du canal 5.8 GHz sur la Radxa Zero 3W via SSH sécurisé.
/// Protégé par un verrou atomique `ssh_busy` pour empêcher les exécutions concurrentes.
pub fn spawn_apply_radxa_channel(
    ch: u16,
    ip_str: String,
    menu_ref: Arc<Mutex<VrMenuState>>,
    ssh_busy: Arc<AtomicBool>,
) {
    if ssh_busy.swap(true, Ordering::AcqRel) {
        menu_ref.lock().set_feedback("SSH DEJA EN COURS", true);
        return;
    }

    let Ok(ip) = ip_str.trim().parse::<std::net::IpAddr>() else {
        ssh_busy.store(false, Ordering::Release);
        menu_ref.lock().set_feedback("IP RADXA INVALIDE", true);
        return;
    };

    menu_ref.lock().set_feedback("ENVOI CANAL SSH...", false);

    thread::spawn(move || {
        let res = apply_radxa_wifi_channel_ssh(ch, ip);
        ssh_busy.store(false, Ordering::Release);
        match res {
            Ok(()) => {
                log::info!("[Menu VR] Canal 5.8GHz {} appliqué sur Radxa {}", ch, ip);
                menu_ref.lock().set_feedback("CANAL RADXA OK", false);
            }
            Err(err_msg) => {
                log::warn!("[Menu VR] Échec SSH canal Radxa ({})", err_msg);
                menu_ref.lock().set_feedback("ECHEC SSH RADXA", true);
            }
        }
    });
}

/// Lance en arrière-plan le réglage à chaud de la puissance VTX (ou mode `AUTO`) via Radxa -> VTX.
pub fn spawn_apply_vtx_txpower(
    mode: VtxTxPowerMode,
    ip_str: String,
    menu_ref: Arc<Mutex<VrMenuState>>,
    ssh_busy: Arc<AtomicBool>,
) {
    if ssh_busy.swap(true, Ordering::AcqRel) {
        menu_ref.lock().set_feedback("SSH DEJA EN COURS", true);
        return;
    }

    let Ok(ip) = ip_str.trim().parse::<std::net::IpAddr>() else {
        ssh_busy.store(false, Ordering::Release);
        menu_ref.lock().set_feedback("IP RADXA INVALIDE", true);
        return;
    };

    menu_ref.lock().set_feedback("ENVOI VTX PWR...", false);

    thread::spawn(move || {
        let res = apply_vtx_txpower_ssh(mode, ip);
        ssh_busy.store(false, Ordering::Release);
        match res {
            Ok(()) => {
                log::info!(
                    "[Menu VR] Puissance VTX ({}) appliquée à chaud via Radxa {}",
                    mode.label(),
                    ip
                );
                let msg = match mode {
                    VtxTxPowerMode::Auto => "VTX AUTO (ALINK) OK".to_string(),
                    VtxTxPowerMode::Manual(p) => format!("VTX PWR {} OK", p),
                };
                menu_ref.lock().set_feedback(msg, false);
            }
            Err(err_msg) => {
                log::warn!("[Menu VR] Échec SSH puissance VTX ({})", err_msg);
                menu_ref.lock().set_feedback("ECHEC SSH VTX", true);
            }
        }
    });
}
