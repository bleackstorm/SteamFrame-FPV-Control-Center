use super::hidraw_ibex::OpenIbexHidraw;
use super::types::VALVE_VENDOR_ID;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// Niveau de batterie lu depuis `/sys/class/power_supply/`, BlueZ D-Bus (`org.bluez.Battery1`)
/// ou UPower (Steam Controller USB/Puck/BLE ou batterie interne du casque Steam Frame).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerBatteryInfo {
    pub percent: u8,
    pub charging: bool,
}

const HOST_BATTERY_CACHE_TTL: Duration = Duration::from_secs(5);
const HOST_BATTERY_NONE: u16 = u16::MAX;

#[inline]
fn encode_host_battery(val: Option<(u8, bool)>) -> u16 {
    match val {
        Some((pct, charging)) => ((charging as u16) << 8) | (pct as u16),
        None => HOST_BATTERY_NONE,
    }
}

#[inline]
fn decode_host_battery(raw: u16) -> Option<(u8, bool)> {
    if raw == HOST_BATTERY_NONE {
        None
    } else {
        Some(((raw & 0xFF) as u8, (raw >> 8) != 0))
    }
}

/// Lit le niveau de batterie interne du casque Steam Frame (ou PC portable) de manière
/// strictement non bloquante pour la boucle de rendu VR / OSD.
/// Un thread d'arrière-plan dédié rafraîchit la valeur toutes les 5 s via UPower / sysfs.
pub fn read_host_battery_cached() -> Option<(u8, bool)> {
    static CACHE: OnceLock<&'static AtomicU16> = OnceLock::new();
    let slot = *CACHE.get_or_init(|| {
        let cell: &'static AtomicU16 = Box::leak(Box::new(AtomicU16::new(HOST_BATTERY_NONE)));
        let _ = std::thread::Builder::new()
            .name("host-battery-poll".into())
            .spawn(move || loop {
                let fresh = read_host_battery().map(|b| (b.percent, b.charging));
                cell.store(encode_host_battery(fresh), Ordering::Relaxed);
                std::thread::sleep(HOST_BATTERY_CACHE_TTL);
            });
        cell
    });
    decode_host_battery(slot.load(Ordering::Relaxed))
}

/// Lit la batterie système interne du casque Steam Frame / Steam Deck / PC portable.
///
/// 1. Priorité à UPower `DisplayDevice` (`/org/freedesktop/UPower/devices/DisplayDevice`),
///    la même source agrégée que le menu SteamOS du casque (évite tout écart avec le fuel-gauge brut).
/// 2. Repli déterministe sur `/sys/class/power_supply/` (ex. `max1720x_bat_7-36`, `BAT0`, `qcom-battmgr-bat`),
///    en ignorant les chargeurs (`USB`, `Mains`, `Unknown`) et les batteries de périphériques HID/Bluetooth.
pub fn read_host_battery() -> Option<ControllerBatteryInfo> {
    if let Some(info) = read_upower_display_device() {
        return Some(info);
    }

    let mut entries: Vec<_> = fs::read_dir(Path::new("/sys/class/power_supply"))
        .ok()?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    let mut fallback: Option<ControllerBatteryInfo> = None;

    for entry in entries {
        let path = entry.path();
        let entry_name = entry.file_name();
        let Some(name_str) = entry_name.to_str() else {
            continue;
        };
        let ps_uevent = fs::read_to_string(path.join("uevent")).unwrap_or_default();
        let canonical = fs::canonicalize(&path)
            .ok()
            .and_then(|p| p.to_str().map(|s| s.to_string()));
        if !is_host_system_battery(name_str, &ps_uevent, canonical.as_deref()) {
            continue;
        }
        let Some(info) = parse_power_supply_dir_or_uevent(&path, &ps_uevent) else {
            continue;
        };
        let is_preferred = ps_uevent
            .lines()
            .any(|l| l == "POWER_SUPPLY_SCOPE=System" || l == "POWER_SUPPLY_PRESENT=1");
        if is_preferred {
            return Some(info);
        }
        if fallback.is_none() {
            fallback = Some(info);
        }
    }
    fallback
}

fn read_upower_display_device() -> Option<ControllerBatteryInfo> {
    let out = Command::new("upower")
        .args(["-i", "/org/freedesktop/UPower/devices/DisplayDevice"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    parse_upower_display_device_output(&stdout)
}

pub(super) fn parse_upower_display_device_output(stdout: &str) -> Option<ControllerBatteryInfo> {
    let mut is_power_supply = false;
    let mut has_battery_section = false;
    let mut is_present = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("power supply:") {
            is_power_supply = rest.trim().eq_ignore_ascii_case("yes");
        } else if trimmed.eq_ignore_ascii_case("battery") {
            has_battery_section = true;
        } else if let Some(rest) = trimmed.strip_prefix("present:") {
            is_present = rest.trim().eq_ignore_ascii_case("yes");
        }
    }
    if !is_power_supply || !has_battery_section || !is_present {
        return None;
    }
    parse_upower_battery_output(stdout)
}

/// Tente de lire le niveau de batterie du Steam Controller associé à `device_path`
/// (`/dev/hidrawN` ou `/dev/input/eventN`), dans l'ordre :
/// 1. Arborescence sysfs directe (`hid-steam` / USB / Puck)
/// 2. Scan ciblé `/sys/class/power_supply/` (périphériques Valve uniquement)
/// 3. BlueZ D-Bus `org.bluez.Battery1` / UPower pour les manettes Bluetooth BLE (GATT Battery Service)
pub(super) fn read_steam_controller_battery(device_path: &str) -> Option<ControllerBatteryInfo> {
    // 1. Recherche directe dans l'arborescence sysfs du périphérique ouvert
    if let Some(dev_sysfs) = sysfs_device_dir_for_dev_path(device_path) {
        let mut cursor = Some(dev_sysfs.as_path());
        for _ in 0..3 {
            let Some(dir) = cursor else {
                break;
            };
            let ps_dir = dir.join("power_supply");
            if let Some(info) = read_first_battery_in_dir(&ps_dir, false) {
                return Some(info);
            }
            cursor = dir.parent();
        }
    }

    // 2. Repli ciblé : scanner `/sys/class/power_supply/*` pour un périphérique Valve/Steam
    if let Some(info) = read_first_battery_in_dir(Path::new("/sys/class/power_supply"), true) {
        return Some(info);
    }

    // 3. Bluetooth Low Energy (GATT Battery Service 0x180F via BlueZ D-Bus ou UPower)
    if let Some(mac) = bluetooth_mac_for_dev_path(device_path).or_else(find_valve_bt_hidraw_mac) {
        if let Some(info) = read_bluez_battery_by_mac(&mac) {
            return Some(info);
        }
        if let Some(info) = read_upower_battery_by_mac(&mac) {
            return Some(info);
        }
    }

    None
}

fn sysfs_device_dir_for_dev_path(device_path: &str) -> Option<PathBuf> {
    let trimmed = device_path.trim();
    if let Some(name) = trimmed.strip_prefix("/dev/").filter(|n| n.starts_with("hidraw")) {
        let p = PathBuf::from(format!("/sys/class/hidraw/{}/device", name));
        if p.exists() {
            return fs::canonicalize(&p).ok().or(Some(p));
        }
    }
    if let Some(name) = trimmed
        .strip_prefix("/dev/input/")
        .filter(|n| n.starts_with("event"))
    {
        let p = PathBuf::from(format!("/sys/class/input/{}/device", name));
        if p.exists() {
            return fs::canonicalize(&p).ok().or(Some(p));
        }
    }
    None
}

fn bluetooth_mac_for_dev_path(device_path: &str) -> Option<String> {
    let trimmed = device_path.trim();
    if let Some(name) = trimmed.strip_prefix("/dev/").filter(|n| n.starts_with("hidraw")) {
        let uevent_path = format!("/sys/class/hidraw/{}/device/uevent", name);
        if let Ok(uevent) = fs::read_to_string(&uevent_path) {
            if let Some(mac) = parse_hid_uniq_mac(&uevent) {
                return Some(mac);
            }
        }
    }
    if let Some(name) = trimmed
        .strip_prefix("/dev/input/")
        .filter(|n| n.starts_with("event"))
    {
        let uniq_path = format!("/sys/class/input/{}/device/uniq", name);
        if let Ok(uniq) = fs::read_to_string(&uniq_path) {
            if let Some(mac) = normalize_bt_mac(&uniq) {
                return Some(mac);
            }
        }
    }
    None
}

fn find_valve_bt_hidraw_mac() -> Option<String> {
    let entries = fs::read_dir("/sys/class/hidraw").ok()?;
    for entry in entries.flatten() {
        let uevent_path = entry.path().join("device/uevent");
        let Ok(uevent) = fs::read_to_string(&uevent_path) else {
            continue;
        };
        let Some((vid, _pid, _name)) = OpenIbexHidraw::parse_hid_id(&uevent) else {
            continue;
        };
        if vid == VALVE_VENDOR_ID {
            if let Some(mac) = parse_hid_uniq_mac(&uevent) {
                return Some(mac);
            }
        }
    }
    None
}

fn parse_hid_uniq_mac(uevent: &str) -> Option<String> {
    for line in uevent.lines() {
        if let Some(val) = line.strip_prefix("HID_UNIQ=") {
            if let Some(mac) = normalize_bt_mac(val) {
                return Some(mac);
            }
        }
    }
    None
}

/// Valide et normalise une adresse MAC Bluetooth (`fd:c4:52:2a:23:d1` -> `FD_C4_52_2A_23_D1`).
pub(super) fn normalize_bt_mac(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 6
        || !parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return None;
    }
    Some(
        parts
            .iter()
            .map(|p| p.to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join("_"),
    )
}

fn bluetooth_adapters() -> Vec<String> {
    let mut adapters = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/class/bluetooth") {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str() {
                if name.starts_with("hci") && !name.contains(':') {
                    adapters.push(name.to_string());
                }
            }
        }
    }
    if adapters.is_empty() {
        adapters.push("hci0".to_string());
    } else {
        adapters.sort();
    }
    adapters
}

fn read_bluez_battery_by_mac(mac_underscore: &str) -> Option<ControllerBatteryInfo> {
    for hci in bluetooth_adapters() {
        let obj_path = format!("/org/bluez/{}/dev_{}", hci, mac_underscore);
        let out = Command::new("busctl")
            .args([
                "get-property",
                "org.bluez",
                &obj_path,
                "org.bluez.Battery1",
                "Percentage",
            ])
            .output()
            .ok()?;
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if let Some(percent) = parse_busctl_byte_property(&stdout) {
                return Some(ControllerBatteryInfo {
                    percent,
                    charging: false,
                });
            }
        }
    }
    None
}

pub(super) fn parse_busctl_byte_property(stdout: &str) -> Option<u8> {
    let mut parts = stdout.split_whitespace();
    let ty = parts.next()?;
    if ty != "y" {
        return None;
    }
    let val = parts.next()?.parse::<u8>().ok()?;
    Some(val.min(100))
}

fn read_upower_battery_by_mac(mac_underscore: &str) -> Option<ControllerBatteryInfo> {
    for prefix in ["gaming_input_dev_", "battery_dev_"] {
        let obj_path = format!("/org/freedesktop/UPower/devices/{}{}", prefix, mac_underscore);
        let out = Command::new("upower")
            .args(["-i", &obj_path])
            .output()
            .ok()?;
        if out.status.success() {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if let Some(info) = parse_upower_battery_output(&stdout) {
                return Some(info);
            }
        }
    }
    None
}

pub(super) fn parse_upower_battery_output(stdout: &str) -> Option<ControllerBatteryInfo> {
    let mut percent: Option<u8> = None;
    let mut charging = false;
    for line in stdout.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("percentage:") {
            let num_str = rest.trim().trim_end_matches('%').trim();
            if let Ok(val) = num_str.parse::<f32>() {
                if val.is_finite() && val >= 0.0 {
                    percent = Some((val.round() as u8).min(100));
                }
            }
        } else if let Some(rest) = trimmed.strip_prefix("state:") {
            let st = rest.trim().to_ascii_lowercase();
            charging = st == "charging" || st == "pending-charge";
        }
    }
    Some(ControllerBatteryInfo {
        percent: percent?,
        charging,
    })
}

fn read_first_battery_in_dir(ps_root: &Path, require_valve_match: bool) -> Option<ControllerBatteryInfo> {
    let entries = fs::read_dir(ps_root).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let entry_name = entry.file_name();
        let Some(name_str) = entry_name.to_str() else {
            continue;
        };
        let ps_uevent = fs::read_to_string(path.join("uevent")).unwrap_or_default();
        let dev_uevent = fs::read_to_string(path.join("device/uevent")).ok();

        if require_valve_match
            && !is_valve_power_supply_uevent(name_str, &ps_uevent, dev_uevent.as_deref())
        {
            continue;
        }

        // Ne jamais retourner une alimentation secteur (`Mains` / `USB`) ni une batterie système
        if !is_device_battery_supply(name_str, &ps_uevent, !require_valve_match) {
            continue;
        }

        if let Some(info) = parse_power_supply_dir_or_uevent(&path, &ps_uevent) {
            return Some(info);
        }
    }
    None
}

fn parse_power_supply_dir_or_uevent(ps_dir: &Path, ps_uevent: &str) -> Option<ControllerBatteryInfo> {
    if let Some(info) = parse_power_supply_uevent(ps_uevent) {
        return Some(info);
    }
    let cap_raw = fs::read_to_string(ps_dir.join("capacity")).ok()?;
    let percent = cap_raw.trim().parse::<u8>().ok()?.min(100);
    let status = fs::read_to_string(ps_dir.join("status")).unwrap_or_default();
    let charging = status.trim().eq_ignore_ascii_case("Charging");
    Some(ControllerBatteryInfo { percent, charging })
}

pub(super) fn parse_power_supply_uevent(uevent: &str) -> Option<ControllerBatteryInfo> {
    let mut capacity: Option<u8> = None;
    let mut charging = false;
    for line in uevent.lines() {
        if let Some(val) = line.strip_prefix("POWER_SUPPLY_CAPACITY=") {
            if let Ok(pct) = val.trim().parse::<u8>() {
                capacity = Some(pct.min(100));
            }
        } else if let Some(val) = line.strip_prefix("POWER_SUPPLY_STATUS=") {
            charging = val.trim().eq_ignore_ascii_case("Charging");
        }
    }
    Some(ControllerBatteryInfo {
        percent: capacity?,
        charging,
    })
}

pub(super) fn is_host_system_battery(
    entry_name: &str,
    ps_uevent: &str,
    canonical_path: Option<&str>,
) -> bool {
    let mut ps_type: Option<&str> = None;
    let mut ps_scope: Option<&str> = None;
    for line in ps_uevent.lines() {
        if let Some(val) = line.strip_prefix("POWER_SUPPLY_TYPE=") {
            ps_type = Some(val.trim());
        } else if let Some(val) = line.strip_prefix("POWER_SUPPLY_SCOPE=") {
            ps_scope = Some(val.trim());
        }
    }
    if !ps_type.is_some_and(|t| t.eq_ignore_ascii_case("Battery")) {
        return false;
    }
    if ps_scope.is_some_and(|s| s.eq_ignore_ascii_case("Device")) {
        return false;
    }
    let lower = entry_name.to_ascii_lowercase();
    if lower.starts_with("steam-controller")
        || lower.starts_with("hid-")
        || lower.starts_with("sony_")
        || lower.starts_with("ps-controller")
        || lower.starts_with("wacom_")
    {
        return false;
    }
    if let Some(p) = canonical_path {
        let pl = p.to_ascii_lowercase();
        if pl.contains("/bluetooth/") || pl.contains("/hidraw") || pl.contains("/uhid/") {
            return false;
        }
    }
    true
}

pub(super) fn is_device_battery_supply(
    entry_name: &str,
    ps_uevent: &str,
    from_direct_device_tree: bool,
) -> bool {
    let mut ps_type: Option<&str> = None;
    let mut ps_scope: Option<&str> = None;
    for line in ps_uevent.lines() {
        if let Some(val) = line.strip_prefix("POWER_SUPPLY_TYPE=") {
            ps_type = Some(val.trim());
        } else if let Some(val) = line.strip_prefix("POWER_SUPPLY_SCOPE=") {
            ps_scope = Some(val.trim());
        }
    }
    if let Some(t) = ps_type {
        if !t.eq_ignore_ascii_case("Battery") {
            return false;
        }
    }
    if let Some(scope) = ps_scope {
        if scope.eq_ignore_ascii_case("System") {
            return false;
        }
    } else if !from_direct_device_tree && !entry_name.starts_with("steam-controller-battery") {
        // Exclure les batteries système typiques (`BAT0`, `BAT1`, `max1720x_bat_*`, `qcom-battmgr-bat`)
        let lower = entry_name.to_ascii_lowercase();
        if lower.starts_with("bat")
            || lower.contains("_bat")
            || lower.contains("battmgr")
            || lower.contains("ac")
        {
            return false;
        }
    }
    true
}

pub(super) fn is_valve_power_supply_uevent(
    entry_name: &str,
    ps_uevent: &str,
    dev_uevent: Option<&str>,
) -> bool {
    if entry_name.starts_with("steam-controller-battery") {
        return true;
    }
    if let Some(dev) = dev_uevent {
        if let Some((vid, _pid, name)) = OpenIbexHidraw::parse_hid_id(dev) {
            if vid == VALVE_VENDOR_ID {
                return true;
            }
            let lower = name.to_ascii_lowercase();
            if lower.contains("steam controller")
                || lower.contains("steam ctrl")
                || lower.contains("ibex")
            {
                return true;
            }
        }
    }
    let mut scope_is_device = false;
    let mut model_matches = false;
    for line in ps_uevent.lines() {
        if let Some(val) = line.strip_prefix("POWER_SUPPLY_SCOPE=") {
            if val.trim().eq_ignore_ascii_case("Device") {
                scope_is_device = true;
            }
        } else if let Some(val) = line.strip_prefix("POWER_SUPPLY_MODEL_NAME=") {
            let lower = val.trim().to_ascii_lowercase();
            if lower.contains("steam") || lower.contains("ibex") || lower.contains("valve") {
                model_matches = true;
            }
        }
    }
    scope_is_device && model_matches
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_power_supply_uevent_discharging_and_charging() {
        let uevent = "\
POWER_SUPPLY_NAME=steam-controller-battery-1
POWER_SUPPLY_TYPE=Battery
POWER_SUPPLY_STATUS=Discharging
POWER_SUPPLY_SCOPE=Device
POWER_SUPPLY_CAPACITY=78
";
        assert_eq!(
            parse_power_supply_uevent(uevent),
            Some(ControllerBatteryInfo {
                percent: 78,
                charging: false
            })
        );

        let charging_uevent = "\
POWER_SUPPLY_NAME=hid-aa:bb:cc:dd:ee:ff-battery
POWER_SUPPLY_TYPE=Battery
POWER_SUPPLY_STATUS=Charging
POWER_SUPPLY_SCOPE=Device
POWER_SUPPLY_CAPACITY=105
";
        assert_eq!(
            parse_power_supply_uevent(charging_uevent),
            Some(ControllerBatteryInfo {
                percent: 100,
                charging: true
            })
        );
    }

    #[test]
    fn test_valve_power_supply_matching_and_system_battery_rejection() {
        // 1. Pilote hid-steam
        assert!(is_valve_power_supply_uevent(
            "steam-controller-battery-0",
            "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_CAPACITY=65\n",
            None
        ));

        // 2. Steam Controller 2 (Ibex) via Bluetooth HID Battery Service
        let bt_dev_uevent = "HID_ID=0005:000028DE:00001305\nHID_NAME=Steam Controller\n";
        let bt_ps_uevent =
            "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_SCOPE=Device\nPOWER_SUPPLY_CAPACITY=82\n";
        assert!(is_valve_power_supply_uevent(
            "hid-aa:bb:cc:dd:ee:ff-battery",
            bt_ps_uevent,
            Some(bt_dev_uevent)
        ));
        assert!(is_device_battery_supply(
            "hid-aa:bb:cc:dd:ee:ff-battery",
            bt_ps_uevent,
            false
        ));

        // 3. Batterie système du PC portable ou du Steam Frame -> rejetée pour la manette
        let sys_bat = "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_SCOPE=System\nPOWER_SUPPLY_CAPACITY=90\n";
        assert!(!is_valve_power_supply_uevent("BAT0", sys_bat, None));
        assert!(!is_device_battery_supply("BAT0", sys_bat, false));
        assert!(!is_device_battery_supply("qcom-battmgr-bat", sys_bat, false));
        assert!(!is_device_battery_supply(
            "max1720x_bat_7-36",
            "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_CAPACITY=77\n",
            false
        ));

        // 4. Alimentation secteur Mains -> rejetée
        let ac = "POWER_SUPPLY_TYPE=Mains\nPOWER_SUPPLY_ONLINE=1\n";
        assert!(!is_device_battery_supply("AC", ac, true));
    }

    #[test]
    fn test_bluetooth_dbus_upower_and_host_battery_parsers() {
        assert_eq!(
            normalize_bt_mac("fd:c4:52:2a:23:d1\n").as_deref(),
            Some("FD_C4_52_2A_23_D1")
        );
        assert!(normalize_bt_mac("not-a-mac").is_none());

        assert_eq!(parse_busctl_byte_property("y 92\n"), Some(92));
        assert_eq!(parse_busctl_byte_property("y 120"), Some(100));
        assert_eq!(parse_busctl_byte_property("s \"bad\""), None);

        let upower_out = "\
  native-path:          /org/bluez/hci0/dev_FD_C4_52_2A_23_D1
  model:                Steam Ctrl (BT) FXA9954800CC2
  gaming-input
    state:               charging
    percentage:          92%
";
        assert_eq!(
            parse_upower_battery_output(upower_out),
            Some(ControllerBatteryInfo {
                percent: 92,
                charging: true
            })
        );

        // Batterie casque Steam Frame (max1720x_bat_7-36) reconnue comme batterie hôte
        let sf_uevent = "\
POWER_SUPPLY_NAME=max1720x_bat_7-36
POWER_SUPPLY_TYPE=Battery
POWER_SUPPLY_STATUS=Charging
POWER_SUPPLY_PRESENT=1
POWER_SUPPLY_CAPACITY=77
";
        assert!(is_host_system_battery(
            "max1720x_bat_7-36",
            sf_uevent,
            Some("/sys/devices/platform/soc@0/ac0000.geniqup/a88000.i2c/i2c-7/7-0036/power_supply/max1720x_bat_7-36")
        ));
        // Chargeurs USB/PMIC et manettes BT rejetés pour la batterie hôte
        assert!(!is_host_system_battery(
            "pm8550b-charger",
            "POWER_SUPPLY_TYPE=Unknown\nPOWER_SUPPLY_ONLINE=1\n",
            None
        ));
        assert!(!is_host_system_battery(
            "hid-fd:c4:52:2a:23:d1-battery",
            "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_SCOPE=Device\nPOWER_SUPPLY_CAPACITY=92\n",
            None
        ));

        // UPower DisplayDevice : casque avec batterie présente vs PC fixe sans batterie
        let upower_sf = "\
  power supply:         yes
  updated:              Mon 21 Dec 2026 09:00:00 PM CET (2 seconds ago)
  battery
    present:             yes
    state:               discharging
    percentage:          83%
";
        assert_eq!(
            parse_upower_display_device_output(upower_sf),
            Some(ControllerBatteryInfo {
                percent: 83,
                charging: false
            })
        );
        let upower_desktop = "\
  power supply:         no
  unknown
    warning-level:       none
    percentage:          0%
    icon-name:          'battery-missing-symbolic'
";
        assert_eq!(parse_upower_display_device_output(upower_desktop), None);
    }
}
