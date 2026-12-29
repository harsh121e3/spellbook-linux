//! Linux ASUS & power daemon status monitor (systemd units: `asusd`, `supergfxd`,
//! `nvidia-powerd`, `power-profiles-daemon`, `tuned-ppd`, `spellbook-gpu-boot`).

use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsusServiceEntry {
    pub name: String,
    pub display_name: String,
    pub state: String,
    pub start_mode: String,
    pub running: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsusServicesStatus {
    pub running_count: usize,
    pub installed_count: usize,
    pub services: Vec<AsusServiceEntry>,
}

const KNOWN_SERVICES: &[(&str, &str)] = &[
    ("asusd.service", "ASUS Linux Daemon (asusd)"),
    ("supergfxd.service", "SuperGFX GPU Daemon (supergfxd)"),
    ("nvidia-powerd.service", "NVIDIA Dynamic Boost (nvidia-powerd)"),
    ("power-profiles-daemon.service", "Power Profiles Daemon"),
    ("tuned-ppd.service", "Tuned Power Profiles (COSMIC)"),
    ("spellbook-gpu-boot.service", "Spellbook GPU Boot Helper"),
];

fn unit_load_active_mode(unit: &str) -> (bool, bool, String, String) {
    let Ok(out) = Command::new("systemctl")
        .args([
            "show",
            unit,
            "--property=LoadState,ActiveState,UnitFileState",
            "--value",
        ])
        .stdin(Stdio::null())
        .output()
    else {
        return (false, false, "unknown".to_string(), "unknown".to_string());
    };
    if !out.status.success() {
        return (false, false, "unknown".to_string(), "unknown".to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines().map(str::trim);
    let load = lines.next().unwrap_or("");
    let active = lines.next().unwrap_or("unknown");
    let unit_file = lines.next().unwrap_or("");
    let installed = load == "loaded";
    let running = active == "active";
    let state = if active.is_empty() { "unknown" } else { active }.to_string();
    let start_mode = if unit_file.is_empty() {
        "static"
    } else {
        unit_file
    }
    .to_string();
    (installed, running, state, start_mode)
}

pub fn is_asus_optimization_running() -> bool {
    if unit_load_active_mode("asusd.service").1 {
        return true;
    }
    // Desktop environments (GNOME/Zorin gsd-media-keys, KDE, XFCE, MATE, Cinnamon, COSMIC)
    // already toggle PipeWire mic mute on KEY_MICMUTE; syncing prevents double-toggling!
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        if !entry
            .file_name()
            .to_string_lossy()
            .chars()
            .all(|c| c.is_ascii_digit())
        {
            continue;
        }
        if let Some(comm) = crate::linux_sysfs::read_attr(entry.path().join("comm")) {
            if matches!(
                comm.as_str(),
                "gsd-media-keys"
                    | "kded5"
                    | "kded6"
                    | "xfsettingsd"
                    | "mate-settings-d"
                    | "csd-media-keys"
                    | "cosmic-osd"
            ) {
                return true;
            }
        }
    }
    false
}

pub fn query_asus_services() -> AsusServicesStatus {
    let mut services = Vec::new();
    for &(unit, label) in KNOWN_SERVICES {
        let (installed, running, state, start_mode) = unit_load_active_mode(unit);
        if installed {
            services.push(AsusServiceEntry {
                name: unit.to_string(),
                display_name: label.to_string(),
                state,
                start_mode,
                running,
            });
        }
    }
    let running_count = services.iter().filter(|s| s.running).count();
    let installed_count = services.len();
    AsusServicesStatus {
        running_count,
        installed_count,
        services,
    }
}

pub fn stop_asus_services() -> Result<(AsusServicesStatus, String), String> {
    let mut stopped = 0usize;
    for unit in ["asusd.service", "supergfxd.service"] {
        let (installed, running, _, _) = unit_load_active_mode(unit);
        if installed && running {
            let ok = Command::new("pkexec")
                .args(["systemctl", "stop", unit])
                .stdin(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                stopped += 1;
            }
        }
    }
    let status = query_asus_services();
    let msg = if stopped > 0 {
        format!("Stopped {stopped} conflicting ASUS Linux daemon(s)")
    } else {
        "No conflicting ASUS Linux daemons (asusd/supergfxd) were running".to_string()
    };
    Ok((status, msg))
}

pub fn start_asus_services() -> Result<(AsusServicesStatus, String), String> {
    let mut started = 0usize;
    for unit in ["asusd.service", "supergfxd.service"] {
        let (installed, running, _, _) = unit_load_active_mode(unit);
        if installed && !running {
            let ok = Command::new("pkexec")
                .args(["systemctl", "start", unit])
                .stdin(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                started += 1;
            }
        }
    }
    let status = query_asus_services();
    let msg = if started > 0 {
        format!("Started {started} ASUS Linux daemon(s)")
    } else {
        "No stopped ASUS Linux daemons found".to_string()
    };
    Ok((status, msg))
}
