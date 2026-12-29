//! Linux ASUS & power daemon status monitor (systemd units: `asusd`, `supergfxd`,
//! `nvidia-powerd`, `power-profiles-daemon`, `tuned-ppd`, `spellbook-gpu-boot`).

use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsusServiceEntry {
    pub name: String,
    pub display_name: String,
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

fn unit_load_and_active(unit: &str) -> (bool, bool) {
    let Ok(out) = Command::new("systemctl")
        .args(["show", unit, "--property=LoadState,ActiveState", "--value"])
        .stdin(Stdio::null())
        .output()
    else {
        return (false, false);
    };
    if !out.status.success() {
        return (false, false);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines().map(str::trim);
    let load = lines.next().unwrap_or("");
    let active = lines.next().unwrap_or("");
    let installed = load == "loaded";
    let running = active == "active";
    (installed, running)
}

pub fn is_asus_optimization_running() -> bool {
    unit_load_and_active("asusd.service").1
}

pub fn query_asus_services() -> AsusServicesStatus {
    let mut services = Vec::new();
    for &(unit, label) in KNOWN_SERVICES {
        let (installed, running) = unit_load_and_active(unit);
        if installed {
            services.push(AsusServiceEntry {
                name: unit.to_string(),
                display_name: label.to_string(),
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
        let (installed, running) = unit_load_and_active(unit);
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
        let (installed, running) = unit_load_and_active(unit);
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
