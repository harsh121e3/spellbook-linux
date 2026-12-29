//! Linux AMD Ryzen CPU package wattage (RAPL / hwmon) and Curve Optimizer undervolting
//! via `ryzen_smu` kernel driver (`/sys/kernel/ryzen_smu_drv`), ported from `g-helper-linux` (`RyzenSmu.cs`).

use std::fs;
use std::path::Path;

use crate::intel;
use crate::linux_sysfs;

pub fn reset_backoff() {
    intel::reset_backoff();
}

/// Samples AMD Ryzen CPU package power in watts via Linux `powercap` RAPL (`intel-rapl:0`,
/// which mainline Linux exposes on AMD Zen CPUs via `amd_energy`/`intel_rapl_common`) or `amdgpu` hwmon.
pub fn sample_ryzen_package_watts() -> Option<f32> {
    if let Some(w) = intel::sample_intel_package_watts() {
        return Some(w);
    }
    if let Some(dir) = linux_sysfs::find_hwmon_by_name(&["amd_energy", "zenergy", "zenpower"]) {
        if let Some(uw) = linux_sysfs::read_int(dir.join("power1_input")) {
            let w = (uw as f32) / 1_000_000.0;
            if (0.5..=250.0).contains(&w) {
                return Some((w * 10.0).round() / 10.0);
            }
        }
    }
    None
}

/// Applies all-core AMD Ryzen Curve Optimizer undervolt (`-30..=0`) via the optional
/// `ryzen_smu` Linux kernel module (`/sys/kernel/ryzen_smu_drv`).
pub fn apply_ryzen_undervolt(offset_mv: i16) -> Result<(), String> {
    let clamped = offset_mv.clamp(-30, 0);
    let smu_dir = Path::new("/sys/kernel/ryzen_smu_drv");
    if !smu_dir.exists() {
        return Err(
            "ryzen_smu kernel driver not loaded (optional: install ryzen_smu for AMD Curve Optimizer)"
                .to_string(),
        );
    }

    let args_path = smu_dir.join("smu_args");
    let cmd_path = smu_dir.join("rsmu_cmd");
    if !args_path.exists() || !cmd_path.exists() {
        return Err("ryzen_smu sysfs command files not found".to_string());
    }

    // Encode negative CO margin in low 16 bits (matching g-helper-linux RyzenSmu.cs)
    let encoded: u32 = if clamped < 0 {
        (0x100000i32 + i32::from(clamped)) as u32
    } else {
        0
    };
    let mut arg_bytes = [0u8; 24];
    arg_bytes[0..4].copy_from_slice(&encoded.to_le_bytes());

    fs::write(&args_path, arg_bytes)
        .map_err(|e| format!("ryzen_smu smu_args write failed (check udev rules): {e}"))?;

    // SetAllCoreCO command ID varies by SMU family; 0x36 (Vermeer/Cezanne/Rembrandt/Phoenix/HawkPoint)
    let codename = linux_sysfs::read_int(smu_dir.join("codename")).unwrap_or(0);
    let cmd_id: u32 = match codename {
        11 | 12 | 13 | 14 | 15 | 16 | 17 | 18 | 19 => 0x07, // Mobile APU MP1/RSMU all-core CO
        _ => 0x36,
    };
    fs::write(&cmd_path, cmd_id.to_le_bytes())
        .map_err(|e| format!("ryzen_smu rsmu_cmd write failed: {e}"))?;

    Ok(())
}
