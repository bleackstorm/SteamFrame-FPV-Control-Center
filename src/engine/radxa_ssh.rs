use crate::engine::vr_menu::VrMenuState;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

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
    // Vérifie qu'au moins la mise à jour config ou `iw` réussit (exit != 0 si tout échoue)
    let remote_cmd = format!(
        "ok=0; \
         if [ -f /etc/wifibroadcast.cfg ]; then sed -i 's/^wifi_channel.*/wifi_channel = {ch}/' /etc/wifibroadcast.cfg && ok=1; fi; \
         for iface in wlan0 wlx*; do if [ -d \"/sys/class/net/$iface\" ]; then iw dev \"$iface\" set channel {ch} HT20 2>/dev/null && ok=1; fi; done; \
         [ \"$ok\" -eq 1 ]"
    );

    thread::spawn(move || {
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
        ssh_busy.store(false, Ordering::Release);
        match res {
            Ok(out) if out.status.success() => {
                log::info!("[Menu VR] Canal 5.8GHz {} appliqué sur Radxa {}", ch, ip);
                menu_ref.lock().set_feedback("CANAL RADXA OK", false);
            }
            Ok(out) => {
                log::warn!(
                    "[Menu VR] Échec SSH canal Radxa (exit={}): {}",
                    out.status,
                    String::from_utf8_lossy(&out.stderr).trim()
                );
                menu_ref.lock().set_feedback("ECHEC SSH RADXA", true);
            }
            Err(e) => {
                log::error!("[Menu VR] Erreur SSH Radxa : {}", e);
                menu_ref.lock().set_feedback("ERREUR SSH", true);
            }
        }
    });
}
