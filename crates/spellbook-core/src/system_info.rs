//! Linux system info, DMI hardware detection, PCI GPU inventory, battery health,
//! backlight brightness, XDG autostart, Steam/Heroic/Lutris game discovery, and process helpers.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::gpu_helper;
use crate::linux_sysfs;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatteryHealthInfo {
    pub design_capacity_mwh: Option<u32>,
    pub full_charge_capacity_mwh: Option<u32>,
    pub health_percent: Option<f32>,
    pub cycle_count: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledGame {
    pub name: String,
    pub exe_name: String,
    pub exe_path: String,
    pub source: String,
    pub cover_data_url: Option<String>,
    pub hero_data_url: Option<String>,
    pub logo_data_url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GpuInventory {
    pub igpu_name: String,
    pub dgpu_name: Option<String>,
    pub is_nvidia_gpu: bool,
    pub is_amd_dgpu: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ForegroundWindowInfo {
    pub is_fullscreen: bool,
    pub process_name: Option<String>,
    pub pid: Option<u32>,
}

pub fn is_process_elevated() -> bool {
    if unsafe { libc::geteuid() == 0 } {
        return true;
    }
    // Report elevated/ready if udev rules granted write access to throttle_thermal_policy or charge limit
    if let Some(p) = linux_sysfs::resolve_attr_path(linux_sysfs::attrs::THROTTLE_THERMAL_POLICY) {
        if fs::OpenOptions::new().write(true).open(p).is_ok() {
            return true;
        }
    }
    if let Some(bat) = linux_sysfs::find_battery_dir() {
        let cap = bat.join("charge_control_end_threshold");
        if fs::OpenOptions::new().write(true).open(cap).is_ok() {
            return true;
        }
    }
    false
}

pub fn query_device_model_and_bios() -> (String, String) {
    let model = linux_sysfs::read_attr(Path::new(linux_sysfs::DMI_ROOT).join("product_name"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "ASUS Laptop".to_string());
    let bios_raw = linux_sysfs::read_attr(Path::new(linux_sysfs::DMI_ROOT).join("bios_version"))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown".to_string());
    let bios = if bios_raw.to_ascii_uppercase().starts_with("BIOS") {
        bios_raw
    } else {
        format!("BIOS {bios_raw}")
    };
    (model, bios)
}

pub fn query_gpu_inventory(is_amd_cpu: bool) -> GpuInventory {
    let mut igpu_name = if is_amd_cpu {
        "AMD Radeon Graphics".to_string()
    } else {
        "Intel Integrated Graphics".to_string()
    };
    let mut dgpu_name: Option<String> = None;
    let mut is_nvidia_gpu = false;
    let mut is_amd_dgpu = false;

    // Try lspci for clean human-readable GPU names
    if let Some(raw) = linux_sysfs::run_cmd_output("lspci", &["-mm"]) {
        for line in raw.lines() {
            let low = line.to_ascii_lowercase();
            if !(low.contains("vga compatible controller") || low.contains("3d controller")) {
                continue;
            }
            let fields: Vec<&str> = line.split('"').collect();
            let vendor = fields.get(3).copied().unwrap_or("");
            let device = fields.get(5).copied().unwrap_or("");
            let clean = if device.is_empty() {
                vendor.to_string()
            } else {
                device.to_string()
            };
            if low.contains("nvidia") {
                is_nvidia_gpu = true;
                dgpu_name = Some(format!("NVIDIA {clean}"));
            } else if low.contains("intel") {
                igpu_name = format!("Intel {clean}");
            } else if low.contains("amd") || low.contains("ati") {
                if low.contains("radeon rx") && !low.contains("integrated") {
                    is_amd_dgpu = true;
                    dgpu_name = Some(format!("AMD {clean}"));
                } else {
                    igpu_name = format!("AMD {clean}");
                }
            }
        }
    }

    if !is_nvidia_gpu {
        if let Some(info) = gpu_helper::find_dgpu_pci() {
            if info.is_nvidia {
                is_nvidia_gpu = true;
                dgpu_name.get_or_insert_with(|| "NVIDIA GeForce dGPU".to_string());
            } else if info.is_amd {
                is_amd_dgpu = true;
                dgpu_name.get_or_insert_with(|| "AMD Radeon dGPU".to_string());
            }
        } else if Path::new("/sys/module/nvidia").exists()
            || linux_sysfs::is_attr_supported(linux_sysfs::attrs::NV_DYNAMIC_BOOST)
        {
            is_nvidia_gpu = true;
            dgpu_name.get_or_insert_with(|| "NVIDIA GeForce dGPU (Eco)".to_string());
        }
    }

    // Refine NVIDIA name with nvidia-smi ONLY if dGPU is awake (zero-wake safe!)
    if is_nvidia_gpu && !gpu_helper::is_dgpu_suspended() {
        if let Some(nv_name) = linux_sysfs::run_cmd_output(
            "nvidia-smi",
            &["--query-gpu=name", "--format=csv,noheader"],
        ) {
            let first = nv_name.lines().next().unwrap_or("").trim();
            if !first.is_empty() {
                dgpu_name = Some(first.to_string());
            }
        }
    }

    GpuInventory {
        igpu_name,
        dgpu_name,
        is_nvidia_gpu,
        is_amd_dgpu,
    }
}

pub fn query_battery_health() -> BatteryHealthInfo {
    let Some(bat) = linux_sysfs::find_battery_dir() else {
        return BatteryHealthInfo {
            design_capacity_mwh: None,
            full_charge_capacity_mwh: None,
            health_percent: None,
            cycle_count: None,
        };
    };

    let (design_mwh, full_mwh) = if let (Some(ed), Some(ef)) = (
        linux_sysfs::read_int(bat.join("energy_full_design")),
        linux_sysfs::read_int(bat.join("energy_full")),
    ) {
        ((ed / 1000).max(0) as u32, (ef / 1000).max(0) as u32)
    } else if let (Some(cd), Some(cf)) = (
        linux_sysfs::read_int(bat.join("charge_full_design")),
        linux_sysfs::read_int(bat.join("charge_full")),
    ) {
        let v_uv = linux_sysfs::read_int(bat.join("voltage_min_design"))
            .or_else(|| linux_sysfs::read_int(bat.join("voltage_now")))
            .unwrap_or(15_400_000);
        let d = ((cd as u128 * v_uv as u128) / 1_000_000_000) as u32;
        let f = ((cf as u128 * v_uv as u128) / 1_000_000_000) as u32;
        (d, f)
    } else {
        (0, 0)
    };

    let design_capacity_mwh = (design_mwh > 0).then_some(design_mwh);
    let full_charge_capacity_mwh = (full_mwh > 0).then_some(full_mwh);
    let health_percent = match (design_capacity_mwh, full_charge_capacity_mwh) {
        (Some(d), Some(f)) if d > 0 => Some(((f as f32 / d as f32) * 1000.0).round() / 10.0),
        _ => None,
    };
    let cycle_count = linux_sysfs::read_int(bat.join("cycle_count"))
        .filter(|&c| c >= 0)
        .map(|c| c as u32);

    BatteryHealthInfo {
        design_capacity_mwh,
        full_charge_capacity_mwh,
        health_percent,
        cycle_count,
    }
}

pub fn get_lcd_brightness() -> Option<u8> {
    let dir = linux_sysfs::find_best_backlight_dir()?;
    let cur = linux_sysfs::read_int(dir.join("brightness"))?;
    let max = linux_sysfs::read_int(dir.join("max_brightness"))?;
    if max <= 0 {
        return None;
    }
    Some(((cur as f64 * 100.0 / max as f64).round() as i64).clamp(0, 100) as u8)
}

pub fn set_lcd_brightness(percent: u8) -> Result<(), String> {
    let Some(dir) = linux_sysfs::find_best_backlight_dir() else {
        return Err("No /sys/class/backlight device found".to_string());
    };
    let max = linux_sysfs::read_int(dir.join("max_brightness")).unwrap_or(100);
    let pct = percent.clamp(4, 100) as f64;
    let raw = ((pct * max as f64) / 100.0).round() as i64;
    linux_sysfs::write_int(dir.join("brightness"), raw.clamp(1, max))
}

pub fn query_windows_accent_hex() -> String {
    // 1. COSMIC theme accent
    let cosmic_accent = linux_sysfs::home_dir()
        .join(".config/cosmic/com.system76.CosmicTheme.Dark/v1/accent");
    if let Ok(raw) = fs::read_to_string(cosmic_accent) {
        if let Some(hex) = parse_ron_rgb_to_hex(&raw) {
            return hex;
        }
    }
    // 2. GNOME 47+ accent-color via gsettings
    if let Some(accent) = linux_sysfs::run_cmd_output(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "accent-color"],
    ) {
        let clean = accent.trim().trim_matches('\'').to_ascii_lowercase();
        let hex = match clean.as_str() {
            "blue" => Some("#3584E4"),
            "teal" => Some("#2190A4"),
            "green" => Some("#3A944A"),
            "yellow" => Some("#C88800"),
            "orange" => Some("#ED5B00"),
            "red" => Some("#E62D42"),
            "pink" => Some("#D56199"),
            "purple" => Some("#9141AC"),
            "slate" => Some("#6F8396"),
            _ => None,
        };
        if let Some(h) = hex {
            return h.to_string();
        }
    }
    // 3. Zorin OS / Ubuntu Yaru GTK theme accent hint
    if let Some(theme) = linux_sysfs::run_cmd_output(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "gtk-theme"],
    ) {
        let low = theme.trim().trim_matches('\'').to_ascii_lowercase();
        if low.contains("green") {
            return "#3A944A".to_string();
        } else if low.contains("red") {
            return "#E62D42".to_string();
        } else if low.contains("orange") {
            return "#ED5B00".to_string();
        } else if low.contains("purple") {
            return "#9141AC".to_string();
        } else if low.contains("pink") {
            return "#D56199".to_string();
        } else if low.contains("grey") || low.contains("gray") {
            return "#7D8B99".to_string();
        } else if low.contains("blue") {
            return "#15A6F0".to_string();
        }
    }
    "#7AAEFF".to_string()
}

fn parse_ron_rgb_to_hex(raw: &str) -> Option<String> {
    let extract = |key: &str| -> Option<f32> {
        let idx = raw.find(key)?;
        let rest = &raw[idx + key.len()..];
        let num: String = rest
            .chars()
            .skip_while(|c| !c.is_ascii_digit() && *c != '.')
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        num.parse::<f32>().ok()
    };
    let r = (extract("red:")?.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (extract("green:")?.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (extract("blue:")?.clamp(0.0, 1.0) * 255.0).round() as u8;
    Some(format!("#{r:02X}{g:02X}{b:02X}"))
}

fn autostart_desktop_path() -> PathBuf {
    linux_sysfs::home_dir()
        .join(".config")
        .join("autostart")
        .join("spellbook.desktop")
}

pub fn get_start_with_windows() -> bool {
    autostart_desktop_path().is_file()
}

pub fn set_start_with_windows(enabled: bool, start_minimized: bool) -> Result<String, String> {
    let path = autostart_desktop_path();
    if !enabled {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("Failed to remove autostart file: {e}"))?;
        }
        return Ok("Disabled Linux XDG autostart".to_string());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let installed_bin = Path::new("/usr/local/bin/spellbook");
    let exe = if installed_bin.is_file() {
        installed_bin.to_string_lossy().to_string()
    } else {
        std::env::current_exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|_| "/usr/local/bin/spellbook".to_string())
    };
    let exec_line = if start_minimized {
        format!("{exe} --minimized")
    } else {
        exe
    };
    let content = format!(
        "[Desktop Entry]\nType=Application\nName=Spellbook\nComment=ASUS TUF & ROG Hardware Control Center for Linux\nExec={exec_line}\nIcon=spellbook\nTerminal=false\nStartupNotify=false\nCategories=Utility;System;HardwareSettings;\nX-GNOME-Autostart-enabled=true\nX-GNOME-Autostart-Delay=3\n"
    );
    fs::write(&path, content).map_err(|e| format!("Failed to write autostart desktop entry: {e}"))?;
    Ok(format!("Enabled Linux XDG autostart ({})", path.display()))
}

pub fn repair_autostart_task_if_needed(_start_minimized: bool) -> bool {
    false
}

pub fn pin_self_to_igpu() -> Result<(), String> {
    Ok(())
}

pub fn pin_lively_wallpaper_to_igpu(_exe: Option<&str>) -> usize {
    0
}

pub fn suspend_lively_for_gpu_switch() -> Option<String> {
    None
}

pub fn resume_lively_after_gpu_switch(_exe: String) {}

pub fn stop_nvidia_container_services() {
    let _ = gpu_helper::run_gpu_helper(&["daemon", "stop", "nvidia-powerd"]);
}

pub fn restart_nvidia_container_services() {
    let _ = gpu_helper::run_gpu_helper(&["daemon", "try-restart", "nvidia-powerd"]);
}

pub fn query_nvidia_dgpu_pnp_status() -> (Option<String>, bool, u32) {
    if let Some(info) = gpu_helper::find_dgpu_pci() {
        if info.is_nvidia {
            return (Some(info.bdf), true, 0);
        }
    }
    (None, false, 22)
}

pub fn recover_nvidia_dgpu_pnp() -> bool {
    gpu_helper::restore_nvidia_after_eco();
    gpu_helper::find_dgpu_pci().map(|d| d.is_nvidia).unwrap_or(false)
}

pub fn get_touchpad_enabled() -> Option<bool> {
    if let Some(raw) = linux_sysfs::run_cmd_output(
        "gsettings",
        &["get", "org.gnome.desktop.peripherals.touchpad", "send-events"],
    ) {
        let val = raw.trim().trim_matches('\'');
        return Some(val != "disabled");
    }
    Some(true)
}

pub fn set_touchpad_enabled(enabled: bool) -> bool {
    // Toggle via gsettings (GNOME/Zorin/COSMIC) when available
    let val = if enabled { "enabled" } else { "disabled" };
    let _ = Command::new("gsettings")
        .args(["set", "org.gnome.desktop.peripherals.touchpad", "send-events", val])
        .stdin(Stdio::null())
        .status();
    get_touchpad_enabled().unwrap_or(enabled)
}

pub fn set_clamshell_mode(_enabled: bool) -> Result<(), String> {
    Ok(())
}

pub fn get_user_idle_secs() -> u32 {
    // 1. GNOME / Zorin Mutter IdleMonitor D-Bus (works on X11 & Wayland without root/input group)
    if let Some(out) = linux_sysfs::run_cmd_output(
        "gdbus",
        &[
            "call",
            "--session",
            "--dest",
            "org.gnome.Mutter.IdleMonitor",
            "--object-path",
            "/org/gnome/Mutter/IdleMonitor/Core",
            "--method",
            "org.gnome.Mutter.IdleMonitor.GetIdletime",
        ],
    ) {
        // Output looks like: "(uint64 12345,)"
        let digits: String = out.chars().filter(|c| c.is_ascii_digit()).collect();
        // Skip the "64" prefix from "uint64 " if present
        let ms_str = out
            .split_whitespace()
            .nth(1)
            .map(|s| s.trim_end_matches([',', ')']))
            .unwrap_or(&digits);
        if let Ok(ms) = ms_str.parse::<u64>() {
            return (ms / 1000) as u32;
        }
    }

    // 2. Fallback: evdev keyboard activity timestamp
    let last_ms = crate::light_engine::last_keypress_timestamp_ms();
    if last_ms == 0 {
        return 0;
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    (now_ms.saturating_sub(last_ms) / 1000) as u32
}

pub fn trim_process_working_set() {}
pub fn trim_spellbook_process_tree_working_set() {}

pub fn query_foreground_window_info() -> ForegroundWindowInfo {
    // X11 active window & fullscreen detection via `xprop` (works on GNOME X11, Zorin, XFCE, KDE X11, i3)
    if std::env::var_os("DISPLAY").is_some() {
        if let Some(root_out) =
            linux_sysfs::run_cmd_output("xprop", &["-root", "_NET_ACTIVE_WINDOW"])
        {
            if let Some(win_id) = root_out
                .split_whitespace()
                .rev()
                .find(|t| t.starts_with("0x") && *t != "0x0")
            {
                if let Some(win_out) = linux_sysfs::run_cmd_output(
                    "xprop",
                    &["-id", win_id, "_NET_WM_PID", "_NET_WM_STATE"],
                ) {
                    let mut pid: Option<u32> = None;
                    let mut is_fullscreen = false;
                    for line in win_out.lines() {
                        if line.contains("_NET_WM_PID") {
                            if let Some((_, rhs)) = line.split_once('=') {
                                pid = rhs.trim().parse::<u32>().ok();
                            }
                        } else if line.contains("_NET_WM_STATE_FULLSCREEN") {
                            is_fullscreen = true;
                        }
                    }
                    let process_name = pid.and_then(query_process_name_by_pid);
                    return ForegroundWindowInfo {
                        is_fullscreen,
                        process_name,
                        pid,
                    };
                }
            }
        }
    }
    ForegroundWindowInfo::default()
}

pub fn query_process_name_by_pid(pid: u32) -> Option<String> {
    linux_sysfs::read_attr(format!("/proc/{pid}/comm"))
}

pub fn is_protected_system_process(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    matches!(
        low.as_str(),
        "systemd"
            | "init"
            | "cosmic-comp"
            | "cosmic-session"
            | "gnome-shell"
            | "kwin_wayland"
            | "kwin_x11"
            | "xorg"
            | "xwayland"
            | "sway"
            | "hyprland"
            | "dbus-daemon"
            | "dbus-broker"
            | "pipewire"
            | "wireplumber"
            | "spellbook"
    )
}

pub fn terminate_user_process(pid: u32) -> Result<String, String> {
    let name = query_process_name_by_pid(pid).unwrap_or_else(|| format!("pid-{pid}"));
    if is_protected_system_process(&name) {
        return Err(format!("Refused to terminate protected desktop process '{name}'"));
    }
    gpu_helper::kill_holder_pids(&[pid], false)?;
    Ok(format!("Terminated {name} (PID {pid})"))
}

pub fn is_process_running_by_name(target: &str) -> bool {
    let want = target
        .trim()
        .to_ascii_lowercase()
        .trim_end_matches(".exe")
        .to_string();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().chars().all(|c| c.is_ascii_digit()) {
            if let Some(comm) = linux_sysfs::read_attr(entry.path().join("comm")) {
                if comm.to_ascii_lowercase() == want {
                    return true;
                }
            }
        }
    }
    false
}

pub fn list_running_app_exes() -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            if !entry
                .file_name()
                .to_string_lossy()
                .chars()
                .all(|c| c.is_ascii_digit())
            {
                continue;
            }
            if let Some(comm) = linux_sysfs::read_attr(entry.path().join("comm")) {
                if !comm.is_empty() && !is_protected_system_process(&comm) && seen.insert(comm.clone())
                {
                    out.push(comm);
                }
            }
        }
    }
    out.sort();
    out
}

/// Scans Linux Steam libraries (`~/.local/share/Steam/steamapps` & Flatpak Steam) for installed games.
pub fn scan_installed_games() -> Vec<InstalledGame> {
    let mut games = Vec::new();
    let mut seen = HashSet::new();
    let home = linux_sysfs::home_dir();

    let steam_roots = [
        home.join(".local/share/Steam/steamapps"),
        home.join(".steam/steam/steamapps"),
        home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam/steamapps"),
    ];

    let mut lib_dirs: Vec<PathBuf> = Vec::new();
    for root in &steam_roots {
        if root.is_dir() && !lib_dirs.contains(root) {
            lib_dirs.push(root.clone());
            // Parse libraryfolders.vdf for secondary drives
            if let Ok(vdf) = fs::read_to_string(root.join("libraryfolders.vdf")) {
                for line in vdf.lines() {
                    if line.contains("\"path\"") {
                        let parts: Vec<&str> = line.split('"').collect();
                        if let Some(p) = parts.get(3) {
                            let extra = PathBuf::from(p).join("steamapps");
                            if extra.is_dir() && !lib_dirs.contains(&extra) {
                                lib_dirs.push(extra);
                            }
                        }
                    }
                }
            }
        }
    }

    for lib in lib_dirs {
        let Ok(entries) = fs::read_dir(&lib) else {
            continue;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if !fname.starts_with("appmanifest_") || !fname.ends_with(".acf") {
                continue;
            }
            let Ok(text) = fs::read_to_string(entry.path()) else {
                continue;
            };
            let appid = extract_vdf_field(&text, "appid").unwrap_or_default();
            let name = extract_vdf_field(&text, "name").unwrap_or_default();
            let installdir = extract_vdf_field(&text, "installdir").unwrap_or_default();
            if appid.is_empty() || name.is_empty() {
                continue;
            }
            let low_name = name.to_ascii_lowercase();
            if low_name.contains("proton")
                || low_name.contains("steam linux runtime")
                || low_name.contains("steamworks common")
            {
                continue;
            }
            if !seen.insert(appid.clone()) {
                continue;
            }
            let exe_name = if installdir.is_empty() {
                format!("steam_{appid}")
            } else {
                installdir.clone()
            };
            let cached = crate::game_covers::load_cached_art_bundle(&exe_name, &name);
            games.push(InstalledGame {
                name,
                exe_name,
                exe_path: format!("steam://rungameid/{appid}"),
                source: "Steam".to_string(),
                cover_data_url: cached.cover_data_url,
                hero_data_url: cached.hero_data_url,
                logo_data_url: cached.logo_data_url,
            });
        }
    }

    // Also scan Heroic Games Launcher (Epic / GOG / Sideload — native & Flatpak)
    let heroic_roots = [
        home.join(".config/heroic"),
        home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic"),
    ];
    for hroot in heroic_roots {
        if !hroot.is_dir() {
            continue;
        }
        // Epic (Legendary) installed.json
        let leg_path = hroot.join("legendaryConfig/legendary/installed.json");
        if let Ok(raw) = fs::read_to_string(&leg_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(obj) = val.as_object() {
                    for (app_name, info) in obj {
                        let title = info
                            .get("title")
                            .and_then(|v| v.as_str())
                            .unwrap_or(app_name)
                            .trim()
                            .to_string();
                        if title.is_empty() || !seen.insert(format!("heroic-epic-{app_name}")) {
                            continue;
                        }
                        let exe_name = info
                            .get("executable")
                            .and_then(|v| v.as_str())
                            .and_then(|p| Path::new(p).file_name())
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_else(|| app_name.clone());
                        let cached = crate::game_covers::load_cached_art_bundle(&exe_name, &title);
                        games.push(InstalledGame {
                            name: title,
                            exe_name,
                            exe_path: format!("heroic://launch/legendary/{app_name}"),
                            source: "Heroic (Epic)".to_string(),
                            cover_data_url: cached.cover_data_url,
                            hero_data_url: cached.hero_data_url,
                            logo_data_url: cached.logo_data_url,
                        });
                    }
                }
            }
        }
        // GOG installed.json
        let gog_path = hroot.join("gog_store/installed.json");
        if let Ok(raw) = fs::read_to_string(&gog_path) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
                if let Some(arr) = val.get("installed").and_then(|v| v.as_array()) {
                    for item in arr {
                        let app_id = item.get("appName").and_then(|v| v.as_str()).unwrap_or("");
                        let install_path = item.get("install_path").and_then(|v| v.as_str()).unwrap_or("");
                        let title = Path::new(install_path)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| app_id.to_string());
                        if app_id.is_empty() || title.is_empty() || !seen.insert(format!("heroic-gog-{app_id}")) {
                            continue;
                        }
                        let cached = crate::game_covers::load_cached_art_bundle(app_id, &title);
                        games.push(InstalledGame {
                            name: title,
                            exe_name: app_id.to_string(),
                            exe_path: format!("heroic://launch/gog/{app_id}"),
                            source: "Heroic (GOG)".to_string(),
                            cover_data_url: cached.cover_data_url,
                            hero_data_url: cached.hero_data_url,
                            logo_data_url: cached.logo_data_url,
                        });
                    }
                }
            }
        }
    }

    // Also scan Lutris YAML game configs (~/.config/lutris/games/*.yml)
    let lutris_games_dir = home.join(".config/lutris/games");
    if let Ok(entries) = fs::read_dir(&lutris_games_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            let fname = entry.file_name().to_string_lossy().to_string();
            if !fname.ends_with(".yml") && !fname.ends_with(".yaml") {
                continue;
            }
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            let slug = fname
                .rsplit_once('-')
                .map(|(left, _)| left)
                .unwrap_or(fname.trim_end_matches(".yml").trim_end_matches(".yaml"))
                .to_string();
            let mut title = slug.replace('-', " ");
            let mut exe_name = slug.clone();
            for line in text.lines() {
                let t = line.trim();
                if let Some(rest) = t.strip_prefix("exe:") {
                    let clean = rest.trim().trim_matches(['"', '\'']);
                    if let Some(name) = Path::new(clean).file_name() {
                        exe_name = name.to_string_lossy().to_string();
                    }
                } else if let Some(rest) = t.strip_prefix("name:") {
                    let clean = rest.trim().trim_matches(['"', '\'']);
                    if !clean.is_empty() {
                        title = clean.to_string();
                    }
                }
            }
            if slug.is_empty() || !seen.insert(format!("lutris-{slug}")) {
                continue;
            }
            let cached = crate::game_covers::load_cached_art_bundle(&exe_name, &title);
            games.push(InstalledGame {
                name: title,
                exe_name,
                exe_path: format!("lutris:rungame/{slug}"),
                source: "Lutris".to_string(),
                cover_data_url: cached.cover_data_url,
                hero_data_url: cached.hero_data_url,
                logo_data_url: cached.logo_data_url,
            });
        }
    }

    games.sort_by(|a, b| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()));
    games
}

fn extract_vdf_field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    for line in text.lines() {
        if line.contains(&needle) {
            let parts: Vec<&str> = line.split('"').collect();
            if parts.len() >= 4 && parts[1] == key {
                return Some(parts[3].to_string());
            }
        }
    }
    None
}

pub fn browse_for_game_exe() -> Option<String> {
    if let Some(out) = linux_sysfs::run_cmd_output(
        "zenity",
        &["--file-selection", "--title=Select Game Executable or Script"],
    ) {
        if !out.is_empty() {
            return Some(out);
        }
    }
    if let Some(out) = linux_sysfs::run_cmd_output("kdialog", &["--getopenfilename", "."]) {
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

pub fn ensure_high_perf_gpu_preference(_exe_path: &str) {}

pub fn launch_game_exe(exe_path: &str) -> Result<(), String> {
    let trimmed = exe_path.trim();
    if trimmed.is_empty() {
        return Err("Empty game path".to_string());
    }
    if trimmed.starts_with("steam://") || trimmed.starts_with("heroic://") || trimmed.starts_with("lutris:") {
        // Strip Spellbook's iGPU-pinning & WebKit env vars so launched games/launchers can use the dGPU
        Command::new("xdg-open")
            .arg(trimmed)
            .env_remove("__NV_PRIME_RENDER_OFFLOAD")
            .env_remove("__GLX_VENDOR_LIBRARY_NAME")
            .env_remove("DRI_PRIME")
            .env_remove("WEBKIT_DISABLE_DMABUF_RENDERER")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Failed to launch URL via xdg-open: {e}"))?;
        return Ok(());
    }
    // Launch native games with dGPU offload and without Spellbook's iGPU-pinning env vars
    let mut cmd = Command::new(trimmed);
    cmd.env_remove("DRI_PRIME")
        .env_remove("WEBKIT_DISABLE_DMABUF_RENDERER")
        .env_remove("__NV_PRIME_RENDER_OFFLOAD")
        .env_remove("__GLX_VENDOR_LIBRARY_NAME");
    if let Some(dgpu) = gpu_helper::find_dgpu_pci() {
        if dgpu.is_nvidia {
            cmd.env("__NV_PRIME_RENDER_OFFLOAD", "1")
                .env("__GLX_VENDOR_LIBRARY_NAME", "nvidia")
                .env("__VK_LAYER_NV_optimus", "NVIDIA_only");
        } else if dgpu.is_amd {
            cmd.env("DRI_PRIME", "1");
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to launch '{trimmed}': {e}"))?;
    Ok(())
}
