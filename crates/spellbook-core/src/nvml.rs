//! Zero-wake Linux NVIDIA telemetry & process scanner modeled on `utajum/g-helper-linux`
//! (`LinuxNvidiaGpuControl.cs` + `vendor/gpu-helper`).
//!
//! Never opens `/dev/nvidia*` persistently inside the main Spellbook process (which would
//! block live Eco PCI unbind). Instead checks PCI `runtime_status` first (zero-wake),
//! then queries `gpu-helper nvml-temp` (~3ms) with `nvidia-smi` fallback when awake.

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::gpu_helper;

static ECO_SUPPRESSED: AtomicBool = AtomicBool::new(false);
static LAST_SMI_POLL: Mutex<Option<(Instant, NvidiaTelemetry)>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, Default)]
pub struct NvidiaTelemetry {
    pub temp_c: Option<f32>,
    pub watts: Option<f32>,
    pub usage_pct: Option<f32>,
    pub core_clock_mhz: Option<u32>,
    pub mem_clock_mhz: Option<u32>,
}

pub fn shutdown_for_eco() {
    ECO_SUPPRESSED.store(true, Ordering::SeqCst);
}

pub fn resume_from_eco() {
    ECO_SUPPRESSED.store(false, Ordering::SeqCst);
}

/// Samples NVIDIA GPU telemetry without ever waking a sleeping/D3cold or Eco-disabled dGPU.
pub fn sample_nvidia_telemetry() -> Option<NvidiaTelemetry> {
    if ECO_SUPPRESSED.load(Ordering::SeqCst) {
        return None;
    }
    if !Path::new("/sys/module/nvidia").exists() {
        return None;
    }
    // Zero-wake PCI runtime PM guard!
    if gpu_helper::is_dgpu_suspended() {
        return None;
    }
    if gpu_helper::is_bpf_block_active() {
        return None;
    }

    // Fast path 1: `gpu-helper nvml-temp` (~2-5ms via dlopen libnvidia-ml.so.1)
    if let Some(kv) = gpu_helper::read_nvml_temp_kv() {
        let mut t = NvidiaTelemetry::default();
        t.temp_c = kv.get("temp").and_then(|v| v.parse::<f32>().ok());
        t.usage_pct = kv.get("util").and_then(|v| v.parse::<f32>().ok());
        t.core_clock_mhz = kv.get("clock").and_then(|v| v.parse::<u32>().ok());
        t.mem_clock_mhz = kv.get("mem-clock").and_then(|v| v.parse::<u32>().ok());
        t.watts = kv
            .get("power")
            .and_then(|v| v.parse::<f32>().ok())
            .map(|mw| (mw / 1000.0 * 10.0).round() / 10.0);
        if t.temp_c.is_some() || t.usage_pct.is_some() {
            return Some(t);
        }
    }

    // Fallback 2: throttled `nvidia-smi` (at most once every 2.5s when awake)
    if let Ok(guard) = LAST_SMI_POLL.lock() {
        if let Some((ts, cached)) = *guard {
            if ts.elapsed() < Duration::from_millis(2500) {
                return Some(cached);
            }
        }
    }

    let out = Command::new("nvidia-smi")
        .args([
            "--query-gpu=temperature.gpu,power.draw,utilization.gpu,clocks.current.graphics,clocks.current.memory",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    let cols: Vec<&str> = line.split(',').map(str::trim).collect();
    if cols.len() < 5 {
        return None;
    }
    let parse_f = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite());
    let parse_u = |s: &str| s.parse::<u32>().ok();

    let snap = NvidiaTelemetry {
        temp_c: parse_f(cols[0]),
        watts: parse_f(cols[1]).map(|w| (w * 10.0).round() / 10.0),
        usage_pct: parse_f(cols[2]),
        core_clock_mhz: parse_u(cols[3]),
        mem_clock_mhz: parse_u(cols[4]),
    };

    if let Ok(mut guard) = LAST_SMI_POLL.lock() {
        *guard = Some((Instant::now(), snap));
    }
    Some(snap)
}

/// Lists `(pid, vram_mb)` of processes currently holding the NVIDIA dGPU.
pub fn list_nvidia_gpu_processes() -> Vec<(u32, u32)> {
    if ECO_SUPPRESSED.load(Ordering::SeqCst)
        || !Path::new("/sys/module/nvidia").exists()
        || gpu_helper::is_dgpu_suspended()
    {
        return Vec::new();
    }

    let mut map: std::collections::HashMap<u32, u32> = std::collections::HashMap::new();

    // 1. Try nvidia-smi for exact per-process VRAM MB
    if let Ok(out) = Command::new("nvidia-smi")
        .args([
            "--query-compute-apps=pid,used_gpu_memory",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let cols: Vec<&str> = line.split(',').map(str::trim).collect();
                if cols.len() >= 2 {
                    if let Ok(pid) = cols[0].parse::<u32>() {
                        let mb = cols[1].parse::<u32>().unwrap_or(0);
                        map.entry(pid).and_modify(|v| *v = (*v).max(mb)).or_insert(mb);
                    }
                }
            }
        }
    }

    // 2. Also include graphics / /dev/nvidia* holders from `gpu-helper list`
    for (pid, _comm) in gpu_helper::list_dgpu_holders() {
        map.entry(pid).or_insert(0);
    }

    map.into_iter().collect()
}

/// Caps or resets NVIDIA core clock via `gpu-helper smi -lgc / -rgc`.
pub fn apply_gpu_clock_cap(limit_mhz: u32) -> Result<(), String> {
    if ECO_SUPPRESSED.load(Ordering::SeqCst) || gpu_helper::is_dgpu_suspended() {
        return Ok(());
    }
    if limit_mhz == 0 {
        gpu_helper::run_gpu_helper(&["smi", "-rgc"]).map(|_| ())
    } else {
        let range = format!("210,{}", limit_mhz.clamp(600, 2800));
        gpu_helper::run_gpu_helper(&["smi", "-lgc", &range]).map(|_| ())
    }
}
