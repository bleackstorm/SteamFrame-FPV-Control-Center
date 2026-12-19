use super::hidraw_ibex::OpenIbexHidraw;
use super::types::VALVE_VENDOR_ID;
use std::fs;
use std::path::{Path, PathBuf};

/// Niveau de batterie lu depuis `/sys/class/power_supply/` pour le Steam Controller
/// (pilote noyau `hid-steam`, Bluetooth HID Battery Service ou USB/Puck Ibex).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ControllerBatteryInfo {
    pub percent: u8,
    pub charging: bool,
}

/// Tente de lire le niveau de batterie du Steam Controller associé à `device_path`
/// (`/dev/hidrawN` ou `/dev/input/eventN`), avec repli sur le scan ciblé de
/// `/sys/class/power_supply/` (uniquement les périphériques Valve/Steam, jamais
/// la batterie système du PC ou du casque).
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
    read_first_battery_in_dir(Path::new("/sys/class/power_supply"), true)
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
        // Exclure les batteries système typiques (`BAT0`, `BAT1`, `qcom-battmgr-bat`)
        let lower = entry_name.to_ascii_lowercase();
        if lower.starts_with("bat") || lower.contains("battmgr") || lower.contains("ac") {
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
            if lower.contains("steam controller") || lower.contains("ibex") {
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

        // 3. Batterie système du PC portable ou du Steam Frame -> rejetée
        let sys_bat = "POWER_SUPPLY_TYPE=Battery\nPOWER_SUPPLY_SCOPE=System\nPOWER_SUPPLY_CAPACITY=90\n";
        assert!(!is_valve_power_supply_uevent("BAT0", sys_bat, None));
        assert!(!is_device_battery_supply("BAT0", sys_bat, false));
        assert!(!is_device_battery_supply("qcom-battmgr-bat", sys_bat, false));

        // 4. Alimentation secteur Mains -> rejetée
        let ac = "POWER_SUPPLY_TYPE=Mains\nPOWER_SUPPLY_ONLINE=1\n";
        assert!(!is_device_battery_supply("AC", ac, true));
    }
}
