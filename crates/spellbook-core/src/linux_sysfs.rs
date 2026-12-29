//! Linux sysfs, hwmon, firmware-attributes (`asus-armoury`), power_supply, backlight,
//! and XDG path helpers ported from `utajum/g-helper-linux` (`SysfsHelper.cs` + `AsusAttributes.cs`).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const ASUS_WMI_PLATFORM: &str = "/sys/devices/platform/asus-nb-wmi";
pub const ASUS_BUS_PLATFORM: &str = "/sys/bus/platform/devices/asus-nb-wmi";
pub const FIRMWARE_ATTRIBUTES: &str = "/sys/class/firmware-attributes/asus-armoury/attributes";
pub const PLATFORM_PROFILE: &str = "/sys/firmware/acpi/platform_profile";
pub const PLATFORM_PROFILE_CHOICES: &str = "/sys/firmware/acpi/platform_profile_choices";
pub const PLATFORM_PROFILE_CLASS_ROOT: &str = "/sys/class/platform-profile";
pub const HWMON_ROOT: &str = "/sys/class/hwmon";
pub const POWER_SUPPLY_ROOT: &str = "/sys/class/power_supply";
pub const BACKLIGHT_ROOT: &str = "/sys/class/backlight";
pub const LEDS_ROOT: &str = "/sys/class/leds";
pub const THERMAL_ROOT: &str = "/sys/class/thermal";
pub const DMI_ROOT: &str = "/sys/class/dmi/id";
pub const INTEL_PSTATE: &str = "/sys/devices/system/cpu/intel_pstate";
pub const CPUFREQ_BOOST: &str = "/sys/devices/system/cpu/cpufreq/boost";

#[derive(Debug, Clone, Copy)]
pub struct AttrDef {
    pub legacy_name: &'static str,
    pub fw_attr_name: &'static str,
    pub prefer_fw_attr: bool,
}

impl AttrDef {
    pub const fn new(legacy: &'static str, fw: &'static str, prefer_fw: bool) -> Self {
        Self {
            legacy_name: legacy,
            fw_attr_name: fw,
            prefer_fw_attr: prefer_fw,
        }
    }
}

pub mod attrs {
    use super::AttrDef;

    pub const THROTTLE_THERMAL_POLICY: AttrDef =
        AttrDef::new("throttle_thermal_policy", "throttle_thermal_policy", false);
    pub const PPT_PL1_SPL: AttrDef = AttrDef::new("ppt_pl1_spl", "ppt_pl1_spl", false);
    pub const PPT_PL2_SPPT: AttrDef = AttrDef::new("ppt_pl2_sppt", "ppt_pl2_sppt", false);
    pub const PPT_FPPT: AttrDef = AttrDef::new("ppt_fppt", "ppt_pl3_fppt", false);
    pub const PPT_APU_SPPT: AttrDef = AttrDef::new("ppt_apu_sppt", "ppt_apu_sppt", false);
    pub const PPT_PLATFORM_SPPT: AttrDef =
        AttrDef::new("ppt_platform_sppt", "ppt_platform_sppt", false);
    pub const NV_DYNAMIC_BOOST: AttrDef =
        AttrDef::new("nv_dynamic_boost", "nv_dynamic_boost", false);
    pub const NV_TEMP_TARGET: AttrDef = AttrDef::new("nv_temp_target", "nv_temp_target", false);
    pub const DGPU_DISABLE: AttrDef = AttrDef::new("dgpu_disable", "dgpu_disable", true);
    pub const GPU_MUX_MODE: AttrDef = AttrDef::new("gpu_mux_mode", "gpu_mux_mode", true);
    pub const EGPU_ENABLE: AttrDef = AttrDef::new("egpu_enable", "egpu_enable", true);
    pub const EGPU_CONNECTED: AttrDef = AttrDef::new("egpu_connected", "egpu_connected", false);
    pub const PANEL_OD: AttrDef = AttrDef::new("panel_od", "panel_overdrive", false);
    pub const MINI_LED_MODE: AttrDef = AttrDef::new("mini_led_mode", "mini_led_mode", false);
    pub const SCREEN_AUTO_BRIGHTNESS: AttrDef =
        AttrDef::new("screen_auto_brightness", "screen_auto_brightness", true);
    pub const BOOT_SOUND: AttrDef = AttrDef::new("boot_sound", "boot_sound", false);
    pub const CHARGE_MODE: AttrDef = AttrDef::new("charge_mode", "charge_mode", false);
}

pub fn xdg_config_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("spellbook");
        }
    }
    home_dir().join(".config").join("spellbook")
}

pub fn xdg_data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_DATA_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("spellbook");
        }
    }
    home_dir().join(".local").join("share").join("spellbook")
}

pub fn xdg_cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("spellbook");
        }
    }
    home_dir().join(".cache").join("spellbook")
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn exists(path: impl AsRef<Path>) -> bool {
    path.as_ref().exists()
}

pub fn read_attr(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_string())
}

pub fn read_int(path: impl AsRef<Path>) -> Option<i64> {
    read_attr(path)?.parse::<i64>().ok()
}

pub fn write_attr(path: impl AsRef<Path>, value: &str) -> Result<(), String> {
    fs::write(path.as_ref(), value)
        .map_err(|e| format!("sysfs write {}='{}' failed: {e}", path.as_ref().display(), value))
}

pub fn write_int(path: impl AsRef<Path>, value: i64) -> Result<(), String> {
    write_attr(path, &value.to_string())
}

pub fn fw_attr_path(attr_name: &str) -> PathBuf {
    Path::new(FIRMWARE_ATTRIBUTES)
        .join(attr_name)
        .join("current_value")
}

/// Resolves the preferred sysfs path for an ASUS attribute across `asus-armoury` firmware-attributes
/// and legacy `asus-nb-wmi` platform/bus sysfs.
pub fn resolve_attr_path(attr: AttrDef) -> Option<PathBuf> {
    let fw = fw_attr_path(attr.fw_attr_name);
    let fw_legacy = fw_attr_path(attr.legacy_name);
    let plat = Path::new(ASUS_WMI_PLATFORM).join(attr.legacy_name);
    let bus = Path::new(ASUS_BUS_PLATFORM).join(attr.legacy_name);

    if attr.prefer_fw_attr {
        for p in [fw, fw_legacy, plat, bus] {
            if p.exists() {
                return Some(p);
            }
        }
    } else {
        for p in [plat, bus, fw, fw_legacy] {
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

pub fn is_attr_supported(attr: AttrDef) -> bool {
    resolve_attr_path(attr).is_some()
}

pub fn read_attr_int(attr: AttrDef) -> Option<i64> {
    let path = resolve_attr_path(attr)?;
    read_int(path)
}

/// Writes an ASUS attribute to all present sysfs backends (both `asus-armoury` and legacy
/// `asus-nb-wmi`), matching `g-helper-linux`'s `WriteToAllBackends` for dual-backend kernels.
pub fn write_attr_all(attr: AttrDef, value: &str) -> Result<(), String> {
    let mut candidates = Vec::new();
    let fw = fw_attr_path(attr.fw_attr_name);
    let plat = Path::new(ASUS_WMI_PLATFORM).join(attr.legacy_name);
    let bus = Path::new(ASUS_BUS_PLATFORM).join(attr.legacy_name);

    if attr.prefer_fw_attr {
        if fw.exists() {
            candidates.push(fw);
        }
        if plat.exists() {
            candidates.push(plat);
        } else if bus.exists() {
            candidates.push(bus);
        }
    } else {
        if fw.exists() {
            candidates.push(fw);
        }
        if plat.exists() {
            candidates.push(plat);
        } else if bus.exists() {
            candidates.push(bus);
        }
    }

    if candidates.is_empty() {
        return Err(format!("ASUS attribute {} not present in sysfs", attr.legacy_name));
    }

    let mut any_ok = false;
    let mut last_err = String::new();
    for path in candidates {
        match write_attr(&path, value) {
            Ok(()) => any_ok = true,
            Err(e) => last_err = e,
        }
    }
    if any_ok {
        Ok(())
    } else {
        Err(last_err)
    }
}

pub fn write_attr_int_all(attr: AttrDef, value: i64) -> Result<(), String> {
    write_attr_all(attr, &value.to_string())
}

pub fn pending_reboot() -> bool {
    let p = Path::new(FIRMWARE_ATTRIBUTES).join("pending_reboot");
    read_int(p) == Some(1)
}

/// Finds the Linux kernel 6.14+/7.0+ `/sys/class/platform-profile/platform-profile-*` directory,
/// preferring the `asus-wmi` provider when multiple exist.
pub fn find_platform_profile_class_dir() -> Option<PathBuf> {
    let entries = fs::read_dir(PLATFORM_PROFILE_CLASS_ROOT).ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    let mut fallback = None;
    for dir in dirs {
        if !dir.join("profile").exists() {
            continue;
        }
        if let Some(name) = read_attr(dir.join("name")) {
            if name.to_ascii_lowercase().contains("asus") {
                return Some(dir);
            }
        }
        if fallback.is_none() {
            fallback = Some(dir);
        }
    }
    fallback
}

/// Returns `(profile_path, choices_path)` for either legacy `/sys/firmware/acpi/platform_profile`
/// or kernel 7.0+ `/sys/class/platform-profile/platform-profile-*/profile`.
pub fn resolve_platform_profile_paths() -> Option<(PathBuf, PathBuf)> {
    let legacy = PathBuf::from(PLATFORM_PROFILE);
    if legacy.exists() {
        return Some((legacy, PathBuf::from(PLATFORM_PROFILE_CHOICES)));
    }
    let dir = find_platform_profile_class_dir()?;
    Some((dir.join("profile"), dir.join("choices")))
}

pub fn has_platform_profile() -> bool {
    resolve_platform_profile_paths().is_some()
}

pub fn find_hwmon_by_name(names: &[&str]) -> Option<PathBuf> {
    let entries = fs::read_dir(HWMON_ROOT).ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for want in names {
        for dir in &dirs {
            if let Some(name) = read_attr(dir.join("name")) {
                if name.eq_ignore_ascii_case(want) {
                    return Some(dir.clone());
                }
            }
        }
    }
    None
}

pub fn find_hwmon_by_name_with_file(required_file: &str, names: &[&str]) -> Option<PathBuf> {
    let entries = fs::read_dir(HWMON_ROOT).ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for want in names {
        for dir in &dirs {
            if let Some(name) = read_attr(dir.join("name")) {
                if name.eq_ignore_ascii_case(want) && dir.join(required_file).exists() {
                    return Some(dir.clone());
                }
            }
        }
    }
    None
}

pub fn find_battery_dir() -> Option<PathBuf> {
    let entries = fs::read_dir(POWER_SUPPLY_ROOT).ok()?;
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();
    for dir in dirs {
        if read_attr(dir.join("type")).as_deref() == Some("Battery") {
            let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.starts_with("BAT") || name.starts_with("BATT") {
                return Some(dir);
            }
        }
    }
    // Fallback: any Battery supply that isn't a peripheral (HID)
    let entries = fs::read_dir(POWER_SUPPLY_ROOT).ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        if read_attr(dir.join("type")).as_deref() == Some("Battery") {
            let scope = read_attr(dir.join("scope")).unwrap_or_default();
            if !scope.eq_ignore_ascii_case("Device") {
                return Some(dir);
            }
        }
    }
    None
}

/// Returns `(barrel_online, usbc_online)` by scanning `/sys/class/power_supply/*`.
pub fn detect_ac_power_sources() -> (bool, bool) {
    let mut barrel_online = false;
    let mut usbc_online = false;
    let Ok(entries) = fs::read_dir(POWER_SUPPLY_ROOT) else {
        return (false, false);
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let supply_type = read_attr(dir.join("type")).unwrap_or_default();
        let online = read_int(dir.join("online")).unwrap_or(0) == 1;
        if !online {
            continue;
        }
        if supply_type.eq_ignore_ascii_case("USB")
            || name.contains("usbc")
            || name.contains("ucsi")
            || name.contains("typec")
        {
            usbc_online = true;
        } else if supply_type.eq_ignore_ascii_case("Mains")
            || name.starts_with("ac")
            || name.contains("acad")
        {
            barrel_online = true;
        }
    }
    (barrel_online, usbc_online)
}

/// Finds the best `/sys/class/backlight/*` directory (`firmware > platform > raw`).
pub fn find_best_backlight_dir() -> Option<PathBuf> {
    let entries = fs::read_dir(BACKLIGHT_ROOT).ok()?;
    let mut best: Option<(i32, PathBuf)> = None;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.join("brightness").exists() || !dir.join("max_brightness").exists() {
            continue;
        }
        let ty = read_attr(dir.join("type")).unwrap_or_else(|| "raw".to_string());
        let mut prio = match ty.as_str() {
            "firmware" => 3,
            "platform" => 2,
            "raw" => 1,
            _ => 0,
        };
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if name.contains("intel") || name.contains("amd") || name.contains("nvidia") {
            prio += 1;
        }
        if best.as_ref().map(|(p, _)| prio > *p).unwrap_or(true) {
            best = Some((prio, dir));
        }
    }
    best.map(|(_, d)| d)
}

pub fn run_cmd_output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn find_executable(name: &str) -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for prefix in [
        "/usr/local/lib/spellbook",
        "/usr/local/lib/ghelper",
        "/usr/local/bin",
        "/usr/bin",
        "/bin",
    ] {
        let cand = Path::new(prefix).join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

pub fn is_cosmic_desktop() -> bool {
    if let Ok(desktop) = std::env::var("XDG_CURRENT_DESKTOP") {
        if desktop.to_ascii_lowercase().contains("cosmic") {
            return true;
        }
    }
    // Fallback: check /proc for cosmic-comp
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            if let Some(comm) = read_attr(entry.path().join("comm")) {
                if comm == "cosmic-comp" {
                    return true;
                }
            }
        }
    }
    false
}

pub fn cosmic_set_power_profile(profile: &str) -> bool {
    run_cmd_output(
        "busctl",
        &[
            "set-property",
            "net.hadess.PowerProfiles",
            "/net/hadess/PowerProfiles",
            "net.hadess.PowerProfiles",
            "ActiveProfile",
            "s",
            profile,
        ],
    )
    .is_some()
}
