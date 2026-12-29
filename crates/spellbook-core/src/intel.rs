//! Linux CPU package power (RAPL `powercap`) and Intel MSR undervolting via `gpu-helper msr-uv`.

use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use crate::gpu_helper;
use crate::linux_sysfs;

static PREV_RAPL: Mutex<Option<(u64, Instant)>> = Mutex::new(None);

pub fn decode_rapl_energy_unit(unit_msr: u64) -> f64 {
    let esu = ((unit_msr >> 8) & 0x1F) as u32;
    0.5f64.powi(esu as i32)
}

pub fn compute_rapl_watts(prev: u32, curr: u32, elapsed_secs: f64, energy_unit_j: f64) -> Option<f32> {
    if elapsed_secs < 0.05 || energy_unit_j <= 0.0 {
        return None;
    }
    let delta = curr.wrapping_sub(prev) as f64;
    let watts = (delta * energy_unit_j) / elapsed_secs;
    if (0.2..=300.0).contains(&watts) {
        Some(((watts as f32) * 10.0).round() / 10.0)
    } else {
        None
    }
}

pub fn reset_backoff() {
    if let Ok(mut g) = PREV_RAPL.lock() {
        *g = None;
    }
}

/// Samples CPU package power in Watts from `/sys/class/powercap/intel-rapl:0/energy_uj`
/// (works on both Intel and AMD Ryzen on Linux when readable).
pub fn sample_intel_package_watts() -> Option<f32> {
    let energy_path = Path::new("/sys/class/powercap/intel-rapl:0/energy_uj");
    if !energy_path.exists() {
        return None;
    }
    let cur_uj = linux_sysfs::read_int(energy_path)? as u64;
    let now = Instant::now();

    let mut guard = PREV_RAPL.lock().ok()?;
    let result = if let Some((prev_uj, prev_ts)) = *guard {
        let elapsed = now.duration_since(prev_ts).as_secs_f64();
        if elapsed >= 0.2 {
            let max_range = linux_sysfs::read_int("/sys/class/powercap/intel-rapl:0/max_energy_range_uj")
                .map(|v| v as u64)
                .unwrap_or(u64::MAX);
            let delta_uj = if cur_uj >= prev_uj {
                cur_uj - prev_uj
            } else if max_range > prev_uj {
                (max_range - prev_uj) + cur_uj
            } else {
                0
            };
            let watts = (delta_uj as f64 / 1_000_000.0) / elapsed;
            if (0.2..=250.0).contains(&watts) {
                Some(((watts as f32) * 10.0).round() / 10.0)
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };

    *guard = Some((cur_uj, now));
    result
}

/// Applies Intel CPU voltage offset (`-150..=0` mV) via `gpu-helper msr-uv`.
pub fn apply_intel_undervolt(mv: i16) -> Result<String, String> {
    let clamped = mv.clamp(-150, 0).to_string();
    gpu_helper::run_gpu_helper(&["msr-uv", &clamped])
}
