//! Rust interface to `g-helper-linux`'s privileged C `gpu-helper` binary
//! (eBPF LSM dGPU block, NVML fast telemetry & holder scan, PCI power/unbind/remove,
//! driver module management, and Intel MSR undervolting).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::linux_sysfs;

const SEARCH_PATHS: &[&str] = &[
    "/usr/local/lib/spellbook/gpu-helper",
    "/usr/local/lib/ghelper/gpu-helper",
];

/// Locates the installed or bundled `gpu-helper` executable.
pub fn find_gpu_helper() -> Option<PathBuf> {
    for p in SEARCH_PATHS {
        let path = Path::new(p);
        if path.is_file() {
            return Some(path.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for rel in ["gpu-helper", "../vendor/gpu-helper/gpu-helper"] {
                let cand = dir.join(rel);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

/// Runs `gpu-helper` with non-interactive `sudo -n` (matching `g-helper-linux`'s
/// `/etc/sudoers.d/zz-spellbook-gpu` NOPASSWD entry), or directly if already root.
pub fn run_gpu_helper(args: &[&str]) -> Result<String, String> {
    let helper = find_gpu_helper()
        .ok_or_else(|| "gpu-helper is not installed (run install/install-linux.sh)".to_string())?;
    let is_root = unsafe { libc::geteuid() == 0 };

    let out = if is_root {
        Command::new(&helper)
            .args(args)
            .stdin(Stdio::null())
            .output()
    } else {
        let mut cmd = Command::new("sudo");
        cmd.arg("-n").arg(&helper).args(args).stdin(Stdio::null());
        cmd.output()
    }
    .map_err(|e| format!("Failed to invoke gpu-helper: {e}"))?;

    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let code = out.status.code().unwrap_or(-1);
        Err(if stderr.is_empty() {
            format!("gpu-helper exited with code {code}: {stdout}")
        } else {
            format!("gpu-helper ({code}): {stderr}")
        })
    }
}

#[derive(Debug, Clone, Default)]
pub struct BpfCaps {
    pub lsm_active: bool,
    pub bpffs: bool,
    pub libbpf: bool,
    pub filter_built: bool,
    pub attached: bool,
}

impl BpfCaps {
    pub fn can_use_ebpf(&self) -> bool {
        self.lsm_active && self.bpffs && self.libbpf && self.filter_built
    }
}

pub fn query_bpf_caps() -> Option<BpfCaps> {
    let raw = run_gpu_helper(&["bpf-caps"]).ok()?;
    let mut caps = BpfCaps::default();
    for line in raw.lines() {
        if let Some((k, v)) = line.split_once('=') {
            let yes = matches!(v.trim(), "1" | "yes" | "true" | "ok");
            match k.trim() {
                "lsm_active" => caps.lsm_active = yes,
                "bpffs" => caps.bpffs = yes,
                "libbpf" => caps.libbpf = yes,
                "filter" => caps.filter_built = yes,
                "attached" => caps.attached = yes,
                _ => {}
            }
        }
    }
    Some(caps)
}

pub fn is_bpf_block_active() -> bool {
    let Ok(out) = run_gpu_helper(&["bpf-block", "status"]) else {
        return false;
    };
    let mut attached = false;
    let mut mode_active = false;
    for tok in out.split_whitespace() {
        if let Some((k, v)) = tok.split_once('=') {
            match k.trim() {
                "attached" => attached = v.trim() == "1",
                "mode" => mode_active = v.trim() == "1",
                _ => {}
            }
        }
    }
    attached && mode_active
}

pub fn bpf_block_on(bdf: &str) -> Result<String, String> {
    run_gpu_helper(&["bpf-block", "on", bdf])
}

pub fn bpf_block_off() -> Result<String, String> {
    run_gpu_helper(&["bpf-block", "off"])
}

#[derive(Debug, Clone)]
pub struct DgpuPciInfo {
    pub bdf: String,
    pub vendor: String,
    pub is_nvidia: bool,
    pub is_amd: bool,
}

/// Scans `/sys/bus/pci/devices` for a discrete GPU (NVIDIA 0x10de or non-boot AMD 0x1002).
pub fn find_dgpu_pci() -> Option<DgpuPciInfo> {
    let entries = fs::read_dir("/sys/bus/pci/devices").ok()?;
    for entry in entries.flatten() {
        let dir = entry.path();
        let vendor = linux_sysfs::read_attr(dir.join("vendor")).unwrap_or_default();
        let class = linux_sysfs::read_attr(dir.join("class")).unwrap_or_default();
        if !class.starts_with("0x0300") && !class.starts_with("0x0302") {
            continue;
        }
        let bdf = entry.file_name().to_string_lossy().to_string();
        if vendor.eq_ignore_ascii_case("0x10de") {
            return Some(DgpuPciInfo {
                bdf,
                vendor,
                is_nvidia: true,
                is_amd: false,
            });
        }
        if vendor.eq_ignore_ascii_case("0x1002") {
            let boot_vga = linux_sysfs::read_attr(dir.join("boot_vga")).unwrap_or_default();
            if boot_vga != "1" {
                return Some(DgpuPciInfo {
                    bdf,
                    vendor,
                    is_nvidia: false,
                    is_amd: true,
                });
            }
        }
    }
    None
}

/// Zero-wake runtime PM check on the discrete GPU PCI device (`"suspended"`, `"active"`, etc.).
pub fn dgpu_runtime_status() -> Option<String> {
    let info = find_dgpu_pci()?;
    linux_sysfs::read_attr(format!(
        "/sys/bus/pci/devices/{}/power/runtime_status",
        info.bdf
    ))
}

/// Returns `true` if the discrete GPU is currently in D3cold/runtime suspended (zero-wake check!).
pub fn is_dgpu_suspended() -> bool {
    dgpu_runtime_status().as_deref() == Some("suspended")
}

/// Returns `true` if `nvidia_drm` is loaded with `refcnt > 0` or an AMD dGPU is active.
pub fn is_dgpu_driver_active() -> bool {
    if Path::new("/sys/module/nvidia_drm").exists() {
        match linux_sysfs::read_int("/sys/module/nvidia_drm/refcnt") {
            Some(r) if r > 0 => return true,
            None => return true, // unreadable -> assume active for safety
            _ => {}
        }
    }
    if let Some(info) = find_dgpu_pci() {
        if info.is_amd && Path::new("/sys/module/amdgpu").exists() {
            let status = linux_sysfs::read_attr(format!(
                "/sys/bus/pci/devices/{}/power/runtime_status",
                info.bdf
            ));
            return status.as_deref() != Some("suspended");
        }
    }
    false
}

/// Fast NVML telemetry read via `gpu-helper nvml-temp` (2-5ms, avoids keeping `/dev/nvidia*` open).
pub fn read_nvml_temp_kv() -> Option<HashMap<String, String>> {
    if is_dgpu_suspended() {
        return None;
    }
    let out = run_gpu_helper(&["nvml-temp"]).ok()?;
    let mut map = HashMap::new();
    for token in out.split_whitespace() {
        if let Some((k, v)) = token.split_once('=') {
            map.insert(k.to_string(), v.to_string());
        }
    }
    if map.is_empty() {
        None
    } else {
        Some(map)
    }
}

/// Lists `(pid, comm)` of processes holding the discrete GPU via `gpu-helper list` or `/proc` fallback.
pub fn list_dgpu_holders() -> Vec<(u32, String)> {
    let my_pid = std::process::id().to_string();
    if let Ok(out) = run_gpu_helper(&["list", &my_pid]) {
        let mut res = Vec::new();
        for line in out.lines() {
            let cols: Vec<&str> = line.split('\t').collect();
            if cols.len() >= 4 {
                if let Ok(pid) = cols[0].trim().parse::<u32>() {
                    res.push((pid, cols[3].trim().to_string()));
                }
            }
        }
        if !res.is_empty() {
            return res;
        }
    }
    // Fallback: scan /proc/<pid>/fd for /dev/nvidia*
    let mut holders = Vec::new();
    let self_pid = std::process::id();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if pid == self_pid {
                continue;
            }
            let fd_dir = entry.path().join("fd");
            let Ok(fds) = fs::read_dir(fd_dir) else {
                continue;
            };
            let mut holds_nv = false;
            for fd in fds.flatten() {
                if let Ok(target) = fs::read_link(fd.path()) {
                    if target.to_string_lossy().contains("/dev/nvidia") {
                        holds_nv = true;
                        break;
                    }
                }
            }
            if holds_nv {
                let comm = linux_sysfs::read_attr(entry.path().join("comm"))
                    .unwrap_or_else(|| format!("pid-{pid}"));
                holders.push((pid, comm));
            }
        }
    }
    holders
}

pub fn kill_holder_pids(pids: &[u32], force: bool) -> Result<(), String> {
    if pids.is_empty() {
        return Ok(());
    }
    let sig = if force { "-9" } else { "-15" };
    let mut args = vec!["kill".to_string(), sig.to_string()];
    for p in pids {
        args.push(p.to_string());
    }
    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
    if run_gpu_helper(&arg_refs).is_ok() {
        return Ok(());
    }
    let libc_sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    for &p in pids {
        unsafe {
            libc::kill(p as libc::pid_t, libc_sig);
        }
    }
    Ok(())
}

/// Attempts to release the NVIDIA driver cleanly via `gpu-helper` (stops `nvidia-powerd`,
/// unbinds PCI, removes modules) so firmware `dgpu_disable=1` can run safely without panic.
pub fn try_release_nvidia_driver() -> Result<(), String> {
    let _ = run_gpu_helper(&["daemon", "stop", "nvidia-powerd"]);
    let _ = run_gpu_helper(&["daemon", "stop", "nvidia-persistenced"]);
    if let Some(info) = find_dgpu_pci() {
        if info.is_nvidia {
            let _ = run_gpu_helper(&["pci-unbind", "nvidia", &info.bdf]);
        }
    }
    for module in ["nvidia_drm", "nvidia_modeset", "nvidia_uvm", "nvidia"] {
        let _ = run_gpu_helper(&["rmmod", module]);
    }
    if is_dgpu_driver_active() {
        Err("NVIDIA driver is still held active by a running session or app".to_string())
    } else {
        let _ = run_gpu_helper(&["vulkan-icd", "hide"]);
        Ok(())
    }
}

pub fn restore_nvidia_after_eco() {
    let _ = run_gpu_helper(&["vulkan-icd", "show"]);
    let _ = linux_sysfs::write_attr("/sys/bus/pci/rescan", "1");
    let _ = run_gpu_helper(&["modprobe", "nvidia"]);
    if let Some(info) = find_dgpu_pci() {
        if info.is_nvidia {
            let _ = run_gpu_helper(&["pci-power", &info.bdf, "auto"]);
        }
    }
    let _ = run_gpu_helper(&["daemon", "try-restart", "nvidia-powerd"]);
}

pub fn find_ryzenadj() -> Option<PathBuf> {
    for p in [
        "/usr/local/lib/spellbook/ryzenadj",
        "/usr/local/lib/ghelper/ryzenadj",
        "/usr/local/bin/ryzenadj",
        "/usr/bin/ryzenadj",
    ] {
        let cand = Path::new(p);
        if cand.is_file() {
            return Some(cand.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for rel in ["ryzenadj", "../vendor/ryzenadj/ryzenadj"] {
                let cand = dir.join(rel);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    None
}
