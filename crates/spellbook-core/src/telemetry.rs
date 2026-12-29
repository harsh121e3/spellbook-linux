//! Live Linux hardware telemetry aggregator (`sysinfo` + ASUS WMI/hwmon + `/sys/class/power_supply`
//! + zero-wake NVML + RAPL CPU wattage + dynamic keyboard lighting state).

use std::collections::VecDeque;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};
use sysinfo::{DiskKind, Disks, System};

use crate::acpi::{AsusAcpi, FanChannel, GpuMode, PerformanceMode};
use crate::linux_sysfs;
use crate::system_info::{get_lcd_brightness, query_foreground_window_info};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PowerSource {
    Battery,
    Barrel,
    UsbC,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TempSample {
    pub cpu_c: f32,
    pub gpu_c: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExternalDriveInfo {
    pub drive_letter: String,
    pub label: String,
    pub kind: String,
    pub file_system: String,
    pub used_gb: f32,
    pub total_gb: f32,
    pub free_gb: f32,
    pub is_usb: bool,
    pub is_removable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TelemetrySnapshot {
    pub cpu_temp_c: Option<f32>,
    pub gpu_temp_c: Option<f32>,
    pub cpu_watts: Option<f32>,
    pub gpu_watts: Option<f32>,
    pub cpu_watts_real: bool,
    pub gpu_watts_real: bool,
    pub cpu_usage_pct: f32,
    pub gpu_usage_pct: Option<f32>,
    pub gpu_core_clock_mhz: Option<u32>,
    pub gpu_mem_clock_mhz: Option<u32>,
    pub cpu_fan_rpm: Option<u32>,
    pub gpu_fan_rpm: Option<u32>,
    pub mid_fan_rpm: Option<u32>,
    pub ram_used_mb: u64,
    pub ram_total_mb: u64,
    pub storage_used_gb: f32,
    pub storage_total_gb: f32,
    pub external_drives: Vec<ExternalDriveInfo>,
    pub battery_percent: Option<u8>,
    pub battery_watts: Option<f32>,
    pub battery_rate_watts: Option<f32>,
    pub battery_remaining_mwh: Option<u32>,
    pub battery_max_mwh: Option<u32>,
    pub battery_time_remaining_secs: Option<u32>,
    pub battery_is_charging: bool,
    pub battery_is_discharging: bool,
    pub power_source: PowerSource,
    pub screen_brightness: u8,
    pub fps: Option<u32>,
    pub fps_source: String,
    pub fps_history: Vec<u32>,
    pub live_light_hex: Option<String>,
    pub audio_peak_pct: u8,
    pub performance_mode: PerformanceMode,
    pub gpu_mode: GpuMode,
    pub hw_gpu_eco: Option<bool>,
    pub hw_gpu_mux_ultimate: Option<bool>,
    pub acpi_connected: bool,
    pub is_fullscreen_active: bool,
    pub foreground_process: Option<String>,
    pub active_auto_rule: Option<String>,
    pub manual_override_active: bool,
    pub temp_history: Vec<TempSample>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BatteryRuntimeDetails {
    pub is_charging: bool,
    pub is_discharging: bool,
    pub rate_watts: Option<f32>,
    pub remaining_mwh: Option<u32>,
    pub max_mwh: Option<u32>,
    pub time_remaining_secs: Option<u32>,
}

pub fn read_power_source(_acpi: &AsusAcpi) -> (PowerSource, Option<u8>) {
    let bat_pct = linux_sysfs::find_battery_dir()
        .and_then(|b| linux_sysfs::read_int(b.join("capacity")))
        .map(|v| v.clamp(0, 100) as u8);

    let (barrel, usbc) = linux_sysfs::detect_ac_power_sources();
    if barrel {
        return (PowerSource::Barrel, bat_pct);
    }
    if usbc {
        return (PowerSource::UsbC, bat_pct);
    }
    // Fallback via battery status
    if let Some(bat) = linux_sysfs::find_battery_dir() {
        let st = linux_sysfs::read_attr(bat.join("status")).unwrap_or_default();
        if st.eq_ignore_ascii_case("Charging") || st.eq_ignore_ascii_case("Full") {
            return (PowerSource::Barrel, bat_pct);
        }
    }
    (PowerSource::Battery, bat_pct)
}

pub fn read_battery_runtime_details(power_source: PowerSource) -> BatteryRuntimeDetails {
    let mut details = BatteryRuntimeDetails::default();
    let Some(bat) = linux_sysfs::find_battery_dir() else {
        return details;
    };

    let status = linux_sysfs::read_attr(bat.join("status")).unwrap_or_default();
    details.is_charging = status.eq_ignore_ascii_case("Charging");
    details.is_discharging = status.eq_ignore_ascii_case("Discharging");

    if let Some(ef) = linux_sysfs::read_int(bat.join("energy_full")) {
        if ef > 0 {
            details.max_mwh = Some((ef / 1000) as u32);
        }
    }
    if let Some(en) = linux_sysfs::read_int(bat.join("energy_now")) {
        if en > 0 {
            details.remaining_mwh = Some((en / 1000) as u32);
        }
    }
    if details.max_mwh.is_none() {
        if let (Some(cf), Some(cn)) = (
            linux_sysfs::read_int(bat.join("charge_full")),
            linux_sysfs::read_int(bat.join("charge_now")),
        ) {
            let v_uv = linux_sysfs::read_int(bat.join("voltage_now")).unwrap_or(15_400_000);
            details.max_mwh = Some(((cf as u128 * v_uv as u128) / 1_000_000_000) as u32);
            details.remaining_mwh = Some(((cn as u128 * v_uv as u128) / 1_000_000_000) as u32);
        }
    }

    let power_w = if let Some(uw) = linux_sysfs::read_int(bat.join("power_now")) {
        Some((uw as f32) / 1_000_000.0)
    } else if let (Some(ua), Some(uv)) = (
        linux_sysfs::read_int(bat.join("current_now")),
        linux_sysfs::read_int(bat.join("voltage_now")),
    ) {
        Some(((ua as f64 * uv as f64) / 1_000_000_000_000.0) as f32)
    } else {
        None
    };

    if let Some(w) = power_w {
        let signed = if details.is_discharging {
            -w.abs()
        } else if details.is_charging {
            w.abs()
        } else {
            0.0
        };
        details.rate_watts = Some((signed * 10.0).round() / 10.0);

        if power_source == PowerSource::Battery && details.is_discharging && w.abs() > 0.5 {
            if let Some(rem_mwh) = details.remaining_mwh {
                let hours = (rem_mwh as f32 / 1000.0) / w.abs();
                let secs = (hours * 3600.0).round() as u32;
                if secs > 0 && secs < 60 * 60 * 48 {
                    details.time_remaining_secs = Some(secs);
                }
            }
        }
    }

    details
}

pub fn logical_drives_bitmask() -> u32 {
    let disks = Disks::new_with_refreshed_list();
    disks.list().len() as u32
}

pub fn sample_storage_and_drives() -> ((f32, f32), Vec<ExternalDriveInfo>) {
    let disks = Disks::new_with_refreshed_list();
    let mut root_used = 0.0f32;
    let mut root_total = 0.0f32;
    let mut externals = Vec::new();

    for disk in disks.list() {
        let mount = disk.mount_point().to_string_lossy().to_string();
        let total = disk.total_space() as f64 / 1_073_741_824.0;
        let avail = disk.available_space() as f64 / 1_073_741_824.0;
        let used = (total - avail).max(0.0);
        if total < 0.5 {
            continue;
        }
        if mount == "/" {
            root_used = (used * 10.0).round() as f32 / 10.0;
            root_total = (total * 10.0).round() as f32 / 10.0;
        } else if mount.starts_with("/media/")
            || mount.starts_with("/run/media/")
            || mount.starts_with("/mnt/")
            || disk.is_removable()
        {
            let label = mount
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("External Drive")
                .to_string();
            let kind = match disk.kind() {
                DiskKind::SSD => "SSD",
                DiskKind::HDD => "HDD",
                _ => {
                    if disk.is_removable() {
                        "USB"
                    } else {
                        "Drive"
                    }
                }
            }
            .to_string();
            externals.push(ExternalDriveInfo {
                drive_letter: mount,
                label,
                kind,
                file_system: disk.file_system().to_string_lossy().to_string(),
                used_gb: (used * 10.0).round() as f32 / 10.0,
                total_gb: (total * 10.0).round() as f32 / 10.0,
                free_gb: (avail * 10.0).round() as f32 / 10.0,
                is_usb: disk.is_removable(),
                is_removable: disk.is_removable(),
            });
        }
    }

    ((root_used, root_total), externals)
}

pub fn open_drive_in_explorer(mount_path: &str) -> Result<(), String> {
    Command::new("xdg-open")
        .arg(mount_path)
        .env_remove("__NV_PRIME_RENDER_OFFLOAD")
        .env_remove("__GLX_VENDOR_LIBRARY_NAME")
        .env_remove("DRI_PRIME")
        .env_remove("WEBKIT_DISABLE_DMABUF_RENDERER")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Failed to open '{mount_path}' via xdg-open: {e}"))?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn sample_telemetry_with_visibility(
    sys: &mut System,
    acpi: &AsusAcpi,
    history: &mut VecDeque<TempSample>,
    fps_history: &mut VecDeque<u32>,
    performance_mode: PerformanceMode,
    gpu_mode: GpuMode,
    fallback_brightness: u8,
    storage: (f32, f32),
    external_drives: Vec<ExternalDriveInfo>,
    active_auto_rule: Option<String>,
    manual_override_active: bool,
    is_amd_cpu: bool,
    is_nvidia_gpu: bool,
    ui_visible: bool,
    need_cpu_temp: bool,
) -> TelemetrySnapshot {
    sys.refresh_cpu_usage();
    sys.refresh_memory();

    let cpu_usage_pct = (sys.global_cpu_usage() * 10.0).round() / 10.0;
    let ram_used_mb = sys.used_memory() / (1024 * 1024);
    let ram_total_mb = sys.total_memory() / (1024 * 1024);

    let (power_source, battery_percent) = read_power_source(acpi);
    let bat_details = read_battery_runtime_details(power_source);
    let hw_gpu_eco = acpi.get_gpu_eco();
    let hw_gpu_mux_ultimate = acpi.get_gpu_mux_ultimate();

    let cpu_temp_c = if ui_visible || need_cpu_temp {
        acpi.get_cpu_temp()
    } else {
        None
    };

    let nv_snap = if ui_visible && is_nvidia_gpu && hw_gpu_eco != Some(true) {
        crate::nvml::sample_nvidia_telemetry()
    } else {
        None
    };

    let gpu_temp_c = if ui_visible {
        nv_snap.and_then(|n| n.temp_c).or_else(|| acpi.get_gpu_temp())
    } else {
        None
    };
    let gpu_watts = nv_snap.and_then(|n| n.watts);
    let gpu_watts_real = gpu_watts.is_some();
    let gpu_usage_pct = nv_snap.and_then(|n| n.usage_pct);
    let gpu_core_clock_mhz = nv_snap.and_then(|n| n.core_clock_mhz);
    let gpu_mem_clock_mhz = nv_snap.and_then(|n| n.mem_clock_mhz);

    let (cpu_watts, cpu_watts_real) = if ui_visible {
        let sampled = if is_amd_cpu {
            crate::ryzen::sample_ryzen_package_watts()
        } else {
            crate::intel::sample_intel_package_watts()
        };
        (sampled, sampled.is_some())
    } else {
        (None, false)
    };

    let cpu_fan_rpm = if ui_visible {
        acpi.get_fan_rpm(FanChannel::Cpu)
    } else {
        None
    };
    let gpu_fan_rpm = if ui_visible {
        acpi.get_fan_rpm(FanChannel::Gpu)
    } else {
        None
    };
    let mid_fan_rpm = if ui_visible {
        acpi.get_fan_rpm(FanChannel::Mid)
    } else {
        None
    };

    if let Some(ct) = cpu_temp_c {
        history.push_back(TempSample {
            cpu_c: ct,
            gpu_c: gpu_temp_c.unwrap_or(0.0),
        });
        while history.len() > 36 {
            history.pop_front();
        }
    }

    let fg = query_foreground_window_info();
    let fps = crate::fps::sample_live_fps(fg.pid);
    if let Some(f) = fps {
        fps_history.push_back(f);
        while fps_history.len() > 24 {
            fps_history.pop_front();
        }
    }

    let screen_brightness = get_lcd_brightness().unwrap_or(fallback_brightness);
    let battery_watts = bat_details
        .rate_watts
        .map(|w| w.abs())
        .or_else(|| acpi.get_battery_discharge_watts().map(|w| w.abs()));

    TelemetrySnapshot {
        cpu_temp_c,
        gpu_temp_c,
        cpu_watts,
        gpu_watts,
        cpu_watts_real,
        gpu_watts_real,
        cpu_usage_pct,
        gpu_usage_pct,
        gpu_core_clock_mhz,
        gpu_mem_clock_mhz,
        cpu_fan_rpm,
        gpu_fan_rpm,
        mid_fan_rpm,
        ram_used_mb,
        ram_total_mb,
        storage_used_gb: storage.0,
        storage_total_gb: storage.1,
        external_drives,
        battery_percent,
        battery_watts,
        battery_rate_watts: bat_details.rate_watts,
        battery_remaining_mwh: bat_details.remaining_mwh,
        battery_max_mwh: bat_details.max_mwh,
        battery_time_remaining_secs: bat_details.time_remaining_secs,
        battery_is_charging: bat_details.is_charging,
        battery_is_discharging: bat_details.is_discharging,
        power_source,
        screen_brightness,
        fps,
        fps_source: "none".to_string(),
        fps_history: fps_history.iter().copied().collect(),
        live_light_hex: crate::light_engine::latest_live_rgb_hex(),
        audio_peak_pct: crate::light_engine::latest_audio_peak_pct(),
        performance_mode,
        gpu_mode,
        hw_gpu_eco,
        hw_gpu_mux_ultimate,
        acpi_connected: acpi.is_connected(),
        is_fullscreen_active: fg.is_fullscreen,
        foreground_process: fg.process_name,
        active_auto_rule,
        manual_override_active,
        temp_history: history.iter().copied().collect(),
    }
}
