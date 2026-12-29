//! Linux CPU Boost, ACPI Platform Profile, CPU Energy Performance Preference (EPP),
//! and COSMIC/PPD D-Bus power profile integration ported from `utajum/g-helper-linux`
//! (`LinuxPowerManager.cs` + `CpuEpp.cs` + `Cosmic.cs`).

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::acpi::PerformanceMode;
use crate::linux_sysfs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CpuBoostMode {
    Disabled = 0,
    Enabled = 1,
    Aggressive = 2,
    EfficientEnabled = 3,
    #[default]
    EfficientAggressive = 4,
}

impl CpuBoostMode {
    pub fn as_index(self) -> u32 {
        self as u32
    }

    pub fn from_index(idx: u32) -> Self {
        match idx {
            0 => Self::Disabled,
            1 => Self::Enabled,
            2 => Self::Aggressive,
            3 => Self::EfficientEnabled,
            _ => Self::EfficientAggressive,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::Enabled => "Enabled",
            Self::Aggressive => "Aggressive",
            Self::EfficientEnabled => "Efficient Enabled",
            Self::EfficientAggressive => "Efficient Aggressive",
        }
    }

    pub fn epp_hint(self) -> &'static str {
        match self {
            Self::Disabled => "power",
            Self::EfficientEnabled => "balance_power",
            Self::Enabled | Self::EfficientAggressive => "balance_performance",
            Self::Aggressive => "performance",
        }
    }
}

/// Applies Linux ACPI `platform_profile` (with synonym fallback `quiet` <-> `low-power`),
/// `powerprofilesctl`, and COSMIC `net.hadess.PowerProfiles` D-Bus. Returns `0` on success.
pub fn apply_windows_power_overlay(mode: PerformanceMode) -> u32 {
    let canonical = mode.platform_profile_name();

    if let Some((profile_path, choices_path)) = linux_sysfs::resolve_platform_profile_paths() {
        let choices_raw = linux_sysfs::read_attr(&choices_path).unwrap_or_default();
        let choices: Vec<&str> = choices_raw.split_whitespace().collect();
        let resolved = resolve_supported_profile(canonical, &choices).unwrap_or(canonical);
        if linux_sysfs::write_attr(&profile_path, resolved).is_ok() {
            return 0;
        }
    }

    let ppd_name = match mode {
        PerformanceMode::Silent => "power-saver",
        PerformanceMode::Turbo => "performance",
        PerformanceMode::Balanced | PerformanceMode::Custom => "balanced",
    };

    if linux_sysfs::run_cmd_output("powerprofilesctl", &["set", ppd_name]).is_some() {
        return 0;
    }
    if linux_sysfs::cosmic_set_power_profile(ppd_name) {
        return 0;
    }
    1
}

fn resolve_supported_profile<'a>(canonical: &'a str, available: &[&'a str]) -> Option<&'a str> {
    if available.is_empty() || available.contains(&canonical) {
        return Some(canonical);
    }
    match canonical {
        "quiet" if available.contains(&"low-power") => Some("low-power"),
        "low-power" if available.contains(&"quiet") => Some("quiet"),
        "quiet" | "low-power" if available.contains(&"balanced") => Some("balanced"),
        "balanced" if available.contains(&"balanced-performance") => Some("balanced-performance"),
        "performance" if available.contains(&"balanced-performance") => Some("balanced-performance"),
        "performance" if available.contains(&"balanced") => Some("balanced"),
        _ => None,
    }
}

pub fn get_cpu_boost_mode() -> Option<CpuBoostMode> {
    let intel_path = Path::new(linux_sysfs::INTEL_PSTATE).join("no_turbo");
    if intel_path.exists() {
        let no_turbo = linux_sysfs::read_int(intel_path)?;
        return Some(if no_turbo == 1 {
            CpuBoostMode::Disabled
        } else {
            CpuBoostMode::Aggressive
        });
    }
    if let Some(boost) = linux_sysfs::read_int(linux_sysfs::CPUFREQ_BOOST) {
        return Some(if boost == 0 {
            CpuBoostMode::Disabled
        } else {
            CpuBoostMode::EfficientAggressive
        });
    }
    // amd-pstate-epp (Linux 6.11+ / 7.0+) exposes per-core cpufreq/boost
    let per_core_boost = Path::new("/sys/devices/system/cpu/cpu0/cpufreq/boost");
    if let Some(boost) = linux_sysfs::read_int(per_core_boost) {
        return Some(if boost == 0 {
            CpuBoostMode::Disabled
        } else {
            CpuBoostMode::EfficientAggressive
        });
    }
    None
}

/// Applies Linux CPU Turbo Boost (`intel_pstate/no_turbo`, `cpufreq/boost`, or per-core
/// `cpu*/cpufreq/boost` on `amd-pstate-epp`) and per-core Energy Performance Preference (EPP).
pub fn set_cpu_boost_mode(mode: CpuBoostMode) -> Result<(), String> {
    let enabled = mode != CpuBoostMode::Disabled;
    let mut boost_ok = false;

    let intel_path = Path::new(linux_sysfs::INTEL_PSTATE).join("no_turbo");
    if intel_path.exists() {
        if linux_sysfs::write_int(&intel_path, if enabled { 0 } else { 1 }).is_ok() {
            boost_ok = true;
        }
    } else if Path::new(linux_sysfs::CPUFREQ_BOOST).exists() {
        if linux_sysfs::write_int(linux_sysfs::CPUFREQ_BOOST, if enabled { 1 } else { 0 }).is_ok()
        {
            boost_ok = true;
        }
    }

    // Apply per-core boost (amd-pstate-epp) and Energy Performance Preference (EPP) across all CPU cores
    let epp = mode.epp_hint();
    let mut epp_ok = false;
    if let Ok(entries) = fs::read_dir("/sys/devices/system/cpu") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with("cpu") || !name[3..].chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            let cpufreq_dir = entry.path().join("cpufreq");
            let core_boost = cpufreq_dir.join("boost");
            if core_boost.exists()
                && linux_sysfs::write_int(&core_boost, if enabled { 1 } else { 0 }).is_ok()
            {
                boost_ok = true;
            }
            let epp_path = cpufreq_dir.join("energy_performance_preference");
            if epp_path.exists() && linux_sysfs::write_attr(&epp_path, epp).is_ok() {
                epp_ok = true;
            }
        }
    }

    if boost_ok || epp_ok {
        Ok(())
    } else {
        Err("CPU boost / EPP sysfs attributes are not writable (install udev rules)".to_string())
    }
}
