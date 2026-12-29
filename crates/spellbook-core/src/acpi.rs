//! Linux ASUS WMI / `asus-armoury` / `hwmon` / `power_supply` / `leds` hardware interface,
//! ported directly from `utajum/g-helper-linux` (`LinuxAsusWmi.cs` + `GPUModeControl.cs`).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use thiserror::Error;

use crate::gpu_helper;
use crate::linux_sysfs::{self, attrs};

static LAST_WRITTEN_TTP_CODE: AtomicI32 = AtomicI32::new(-1);
static LAST_WRITTEN_TTP_MS: AtomicU64 = AtomicU64::new(0);

fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Compatibility ASUS device ID constants preserved for callers across `spellbook-core`.
pub mod dev {
    pub const CHARGER_MODE: u32 = 0x0012_006C;
    pub const CHARGER_BARREL: i32 = 1;
    pub const CHARGER_USB: i32 = 2;

    pub const CPU_FAN: u32 = 0x0011_0013;
    pub const GPU_FAN: u32 = 0x0011_0014;
    pub const MID_FAN: u32 = 0x0011_0031;

    pub const BATTERY_DISCHARGE: u32 = 0x0012_005A;
    pub const BATTERY_LIMIT: u32 = 0x0012_0057;

    pub const PERFORMANCE_MODE: u32 = 0x0012_0075;
    pub const VIVOBOOK_MODE: u32 = 0x0011_0019;

    pub const GPU_ECO_ROG: u32 = 0x0009_0020;
    pub const GPU_ECO_VIVO: u32 = 0x0009_0120;
    pub const GPU_MUX_ROG: u32 = 0x0009_0016;
    pub const GPU_MUX_VIVO: u32 = 0x0009_0026;
    pub const GPU_XG_CONNECTED: u32 = 0x0009_0018;
    pub const GPU_XG: u32 = 0x0009_0019;

    pub const SCREEN_OVERDRIVE: u32 = 0x0005_0019;
    pub const SCREEN_OVERDRIVE_SUPPORT: u32 = 0x0005_0020;
    pub const SCREEN_MINILED1: u32 = 0x0005_001E;
    pub const SCREEN_MINILED2: u32 = 0x0005_002E;
    pub const SCREEN_FHD: u32 = 0x0005_001C;
    pub const SCREEN_HDR_CONTROL: u32 = 0x0005_0071;

    pub const DEVS_CPU_FAN_CURVE: u32 = 0x0011_0024;
    pub const DEVS_GPU_FAN_CURVE: u32 = 0x0011_0025;
    pub const DEVS_MID_FAN_CURVE: u32 = 0x0011_0032;
    pub const FAN_HYSTERESIS: u32 = 0x0011_0034;

    pub const TEMP_CPU: u32 = 0x0012_0094;
    pub const TEMP_GPU: u32 = 0x0012_0097;

    pub const PPT_APU_SPPT: u32 = 0x0012_00A0;
    pub const PPT_APU_SPL: u32 = 0x0012_00A3;
    pub const PPT_APU_FPPT: u32 = 0x0012_00C1;
    pub const PPT_CPU_B0: u32 = 0x0012_00B0;
    pub const PPT_CPU_B1: u32 = 0x0012_00B1;
    pub const PPT_TEMP_LIMIT: u32 = 0x0012_009E;
    pub const PPT_GPU_BOOST: u32 = 0x0012_00C0;
    pub const PPT_GPU_TEMP_TARGET: u32 = 0x0012_00C2;

    pub const TUF_KB_BRIGHTNESS: u32 = 0x0005_0021;
    pub const TUF_KB: u32 = 0x0010_0056;
    pub const TUF_KB2: u32 = 0x0010_005A;
    pub const TUF_KB_STATE: u32 = 0x0010_0057;
    pub const FN_LOCK: u32 = 0x0010_0023;
    pub const BOOT_SOUND: u32 = 0x0013_0022;
    pub const MIC_MUTE_LED: u32 = 0x0004_0017;
}

#[derive(Debug, Error)]
pub enum AcpiError {
    #[error("ASUS Linux WMI/sysfs interface is not available on this machine")]
    NotConnected,
    #[error("Linux sysfs hardware operation failed: {0}")]
    IoctlFailed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PerformanceMode {
    Balanced = 0,
    Turbo = 1,
    Silent = 2,
    Custom = 3,
}

impl PerformanceMode {
    pub fn acpi_code(self) -> i32 {
        match self {
            PerformanceMode::Balanced => 0,
            PerformanceMode::Turbo => 1,
            PerformanceMode::Silent => 2,
            PerformanceMode::Custom => 0,
        }
    }

    pub fn platform_profile_name(self) -> &'static str {
        match self {
            PerformanceMode::Balanced | PerformanceMode::Custom => "balanced",
            PerformanceMode::Turbo => "performance",
            PerformanceMode::Silent => "quiet",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GpuMode {
    Eco = 0,
    Standard = 1,
    Ultimate = 2,
    Optimized = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FanChannel {
    Cpu = 0,
    Gpu = 1,
    Mid = 2,
}

/// Thread-safe Linux ASUS WMI / `asus-armoury` / `hwmon` controller.
pub struct AsusAcpi {
    connected: bool,
    fan_rpm_hwmon: Option<PathBuf>,
    fan_curve_hwmon: Option<PathBuf>,
    asus_base_hwmon: Option<PathBuf>,
    cpu_temp_hwmon: Option<PathBuf>,
    battery_dir: Option<PathBuf>,
    latched_mux_ultimate: Mutex<Option<bool>>,
}

impl AsusAcpi {
    pub fn connect() -> Self {
        let has_wmi = linux_sysfs::exists(linux_sysfs::ASUS_WMI_PLATFORM)
            || linux_sysfs::exists(linux_sysfs::ASUS_BUS_PLATFORM)
            || linux_sysfs::exists(linux_sysfs::FIRMWARE_ATTRIBUTES);

        let fan_rpm_hwmon = linux_sysfs::find_hwmon_by_name_with_file(
            "fan1_input",
            &["asus", "asus_nb_wmi", "asus_custom_fan_curve"],
        )
        .or_else(|| linux_sysfs::find_hwmon_by_name(&["asus_nb_wmi", "asus"]));

        let fan_curve_hwmon =
            linux_sysfs::find_hwmon_by_name(&["asus_custom_fan_curve", "asus_nb_wmi"])
                .or_else(|| fan_rpm_hwmon.clone());

        let asus_base_hwmon =
            linux_sysfs::find_hwmon_by_name(&["asus", "asus_nb_wmi"]).or_else(|| fan_rpm_hwmon.clone());

        let cpu_temp_hwmon = linux_sysfs::find_hwmon_by_name(&["k10temp", "coretemp", "zenpower"]);
        let battery_dir = linux_sysfs::find_battery_dir();

        Self {
            connected: has_wmi,
            fan_rpm_hwmon,
            fan_curve_hwmon,
            asus_base_hwmon,
            cpu_temp_hwmon,
            battery_dir,
            latched_mux_ultimate: Mutex::new(None),
        }
    }

    pub fn is_connected(&self) -> bool {
        self.connected
    }

    pub fn device_init(&self) -> Result<[u8; 16], AcpiError> {
        if !self.connected {
            return Err(AcpiError::NotConnected);
        }
        Ok([0u8; 16])
    }

    pub fn is_supported(&self, device_id: u32) -> bool {
        match device_id {
            dev::PERFORMANCE_MODE => {
                linux_sysfs::is_attr_supported(attrs::THROTTLE_THERMAL_POLICY)
                    || linux_sysfs::has_platform_profile()
            }
            dev::BATTERY_LIMIT => self
                .battery_dir
                .as_ref()
                .map(|b| b.join("charge_control_end_threshold").exists())
                .unwrap_or(false),
            dev::GPU_ECO_ROG | dev::GPU_ECO_VIVO => {
                linux_sysfs::is_attr_supported(attrs::DGPU_DISABLE)
                    || gpu_helper::find_dgpu_pci().is_some()
            }
            dev::GPU_MUX_ROG | dev::GPU_MUX_VIVO => {
                linux_sysfs::is_attr_supported(attrs::GPU_MUX_MODE)
            }
            dev::SCREEN_OVERDRIVE | dev::SCREEN_OVERDRIVE_SUPPORT => {
                linux_sysfs::is_attr_supported(attrs::PANEL_OD)
            }
            dev::SCREEN_MINILED1 | dev::SCREEN_MINILED2 => {
                linux_sysfs::is_attr_supported(attrs::MINI_LED_MODE)
            }
            dev::BOOT_SOUND => linux_sysfs::is_attr_supported(attrs::BOOT_SOUND),
            dev::TUF_KB | dev::TUF_KB2 => {
                Path::new("/sys/class/leds/asus::kbd_backlight/kbd_rgb_mode").exists()
            }
            dev::TUF_KB_BRIGHTNESS => {
                Path::new("/sys/class/leds/asus::kbd_backlight/brightness").exists()
            }
            dev::TUF_KB_STATE => {
                Path::new("/sys/class/leds/asus::kbd_backlight/kbd_rgb_state").exists()
            }
            dev::MID_FAN => self
                .fan_rpm_hwmon
                .as_ref()
                .map(|h| h.join("fan3_input").exists())
                .unwrap_or(false),
            _ => false,
        }
    }

    pub fn device_get(&self, device_id: u32) -> Result<i32, AcpiError> {
        if !self.connected {
            return Err(AcpiError::NotConnected);
        }
        match device_id {
            dev::CHARGER_MODE => {
                let (barrel, usbc) = linux_sysfs::detect_ac_power_sources();
                if barrel {
                    Ok(dev::CHARGER_BARREL)
                } else if usbc {
                    Ok(dev::CHARGER_USB)
                } else {
                    Ok(0)
                }
            }
            dev::PERFORMANCE_MODE => linux_sysfs::read_attr_int(attrs::THROTTLE_THERMAL_POLICY)
                .map(|v| v as i32)
                .ok_or(AcpiError::NotConnected),
            dev::BATTERY_LIMIT => self
                .battery_dir
                .as_ref()
                .and_then(|b| linux_sysfs::read_int(b.join("charge_control_end_threshold")))
                .map(|v| v as i32)
                .ok_or(AcpiError::NotConnected),
            dev::GPU_ECO_ROG | dev::GPU_ECO_VIVO => self
                .get_gpu_eco()
                .map(|v| if v { 1 } else { 0 })
                .ok_or(AcpiError::NotConnected),
            dev::GPU_MUX_ROG | dev::GPU_MUX_VIVO => linux_sysfs::read_attr_int(attrs::GPU_MUX_MODE)
                .map(|v| v as i32)
                .ok_or(AcpiError::NotConnected),
            dev::SCREEN_OVERDRIVE => linux_sysfs::read_attr_int(attrs::PANEL_OD)
                .map(|v| v as i32)
                .ok_or(AcpiError::NotConnected),
            dev::SCREEN_MINILED1 | dev::SCREEN_MINILED2 => {
                linux_sysfs::read_attr_int(attrs::MINI_LED_MODE)
                    .map(|v| v as i32)
                    .ok_or(AcpiError::NotConnected)
            }
            dev::TUF_KB_BRIGHTNESS => {
                linux_sysfs::read_int("/sys/class/leds/asus::kbd_backlight/brightness")
                    .map(|v| v as i32)
                    .ok_or(AcpiError::NotConnected)
            }
            _ => Err(AcpiError::IoctlFailed(format!(
                "Unsupported Linux sysfs read for 0x{device_id:08X}"
            ))),
        }
    }

    pub fn device_set(&self, device_id: u32, status: i32) -> Result<i32, AcpiError> {
        match device_id {
            dev::TUF_KB_BRIGHTNESS => {
                let level = (status & 0x7F).clamp(0, 3);
                linux_sysfs::write_int("/sys/class/leds/asus::kbd_backlight/brightness", level as i64)
                    .map_err(AcpiError::IoctlFailed)?;
                Ok(1)
            }
            dev::BATTERY_LIMIT => self.set_battery_limit(status.clamp(40, 100) as u8),
            dev::SCREEN_OVERDRIVE => self.set_screen_overdrive(status != 0),
            dev::SCREEN_MINILED1 | dev::SCREEN_MINILED2 => self.set_miniled(status != 0),
            dev::BOOT_SOUND => self.set_boot_sound(status != 0),
            dev::MIC_MUTE_LED => self.set_mic_mute_led(status != 0),
            _ => Ok(1),
        }
    }

    pub fn set_performance_mode(&self, mode: PerformanceMode) -> Result<i32, AcpiError> {
        let code = mode.acpi_code();
        LAST_WRITTEN_TTP_CODE.store(code, Ordering::SeqCst);
        LAST_WRITTEN_TTP_MS.store(epoch_ms(), Ordering::SeqCst);
        let mut any_ok = false;

        if linux_sysfs::is_attr_supported(attrs::THROTTLE_THERMAL_POLICY) {
            if linux_sysfs::write_attr_int_all(attrs::THROTTLE_THERMAL_POLICY, code as i64).is_ok() {
                any_ok = true;
            }
        }
        // Also update ACPI platform_profile / power-profiles-daemon / COSMIC D-Bus
        if crate::power::apply_windows_power_overlay(mode) == 0 {
            any_ok = true;
        }

        if any_ok {
            LAST_WRITTEN_TTP_MS.store(epoch_ms(), Ordering::SeqCst);
            Ok(1)
        } else {
            Err(AcpiError::IoctlFailed(
                "Could not write throttle_thermal_policy or platform_profile (check udev rules)"
                    .to_string(),
            ))
        }
    }

    /// Reads the live hardware thermal policy code (`0=Balanced`, `1=Turbo`, `2=Silent`)
    /// from `throttle_thermal_policy` or Kernel 7.0 `platform-profile`.
    pub fn read_hw_thermal_policy_code(&self) -> Option<i32> {
        if let Some(v) = linux_sysfs::read_attr_int(attrs::THROTTLE_THERMAL_POLICY) {
            if (0..=2).contains(&v) {
                return Some(v as i32);
            }
        }
        if let Some((prof_path, _)) = linux_sysfs::resolve_platform_profile_paths() {
            if let Some(name) = linux_sysfs::read_attr(prof_path) {
                return match name.as_str() {
                    "quiet" | "low-power" => Some(2),
                    "performance" => Some(1),
                    "balanced" | "balanced-performance" => Some(0),
                    _ => None,
                };
            }
        }
        None
    }

    /// Returns `true` if Spellbook itself wrote this thermal policy code within the last 1.5s
    /// (prevents self-triggered loops when watching `Fn+F5` kernel-handled policy changes).
    pub fn was_thermal_policy_written_recently(&self, code: i32) -> bool {
        LAST_WRITTEN_TTP_CODE.load(Ordering::SeqCst) == code
            && epoch_ms().saturating_sub(LAST_WRITTEN_TTP_MS.load(Ordering::SeqCst)) < 1500
    }

    pub fn set_battery_limit(&self, percent: u8) -> Result<i32, AcpiError> {
        let clamped = percent.clamp(40, 100) as i64;
        let Some(ref bat) = self.battery_dir else {
            return Err(AcpiError::NotConnected);
        };
        let path = bat.join("charge_control_end_threshold");
        linux_sysfs::write_int(path, clamped).map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    pub fn get_battery_limit(&self) -> Option<u8> {
        let bat = self.battery_dir.as_ref()?;
        linux_sysfs::read_int(bat.join("charge_control_end_threshold"))
            .map(|v| v.clamp(40, 100) as u8)
    }

    /// Reads whether GPU Eco is currently active (either firmware `dgpu_disable == 1`
    /// or `g-helper-linux` eBPF dGPU hide filter attached).
    pub fn get_gpu_eco(&self) -> Option<bool> {
        if let Some(v) = linux_sysfs::read_attr_int(attrs::DGPU_DISABLE) {
            if v == 1 {
                return Some(true);
            }
            if gpu_helper::is_bpf_block_active() {
                return Some(true);
            }
            return Some(false);
        }
        if gpu_helper::find_dgpu_pci().is_some() {
            return Some(gpu_helper::is_bpf_block_active());
        }
        None
    }

    /// Safe GPU Eco switch ported from `g-helper-linux`:
    /// 1. Prefers instant zero-reboot eBPF dGPU block when `gpu-helper` + `CONFIG_BPF_LSM` are ready.
    /// 2. Otherwise guards `dgpu_disable=1` against MUX=0 (Ultimate) and active `nvidia_drm` refcnt!
    pub fn set_gpu_eco(&self, eco: bool) -> Result<i32, AcpiError> {
        if eco && self.get_gpu_mux_ultimate() == Some(true) {
            return Err(AcpiError::IoctlFailed(
                "SAFETY: Cannot enable Eco while BIOS MUX is in Ultimate (dGPU direct)".to_string(),
            ));
        }

        // Path 1: Instant zero-reboot eBPF dGPU block (g-helper-linux default backend!)
        if let Some(caps) = gpu_helper::query_bpf_caps() {
            if caps.can_use_ebpf() {
                if eco {
                    if let Some(dgpu) = gpu_helper::find_dgpu_pci() {
                        if gpu_helper::bpf_block_on(&dgpu.bdf).is_ok() {
                            return Ok(1);
                        }
                    }
                } else if gpu_helper::is_bpf_block_active() {
                    let _ = gpu_helper::bpf_block_off();
                    // Also clear firmware dgpu_disable if it was set
                    if linux_sysfs::read_attr_int(attrs::DGPU_DISABLE) == Some(1) {
                        let _ = linux_sysfs::write_attr_int_all(attrs::DGPU_DISABLE, 0);
                        gpu_helper::restore_nvidia_after_eco();
                    }
                    return Ok(1);
                }
            }
        }

        // Path 2: ASUS firmware `dgpu_disable` with strict g-helper-linux safety guards
        if !linux_sysfs::is_attr_supported(attrs::DGPU_DISABLE) {
            return Err(AcpiError::IoctlFailed(
                "dgpu_disable not exposed and eBPF GPU block not active".to_string(),
            ));
        }

        let current = linux_sysfs::read_attr_int(attrs::DGPU_DISABLE).unwrap_or(0);
        let desired = if eco { 1 } else { 0 };
        if current == desired {
            return Ok(1);
        }

        if eco {
            // SAFETY GUARD (matching g-helper-linux LinuxAsusWmi.cs):
            // Never write dgpu_disable=1 while nvidia_drm refcnt > 0 or amdgpu active (prevents kernel panic!).
            if gpu_helper::is_dgpu_driver_active() {
                if let Err(reason) = gpu_helper::try_release_nvidia_driver() {
                    return Err(AcpiError::IoctlFailed(format!(
                        "SAFETY: Refused dgpu_disable=1 because dGPU driver is active ({reason}). Close GPU apps or enable eBPF GPU block."
                    )));
                }
            }
        }

        linux_sysfs::write_attr_int_all(attrs::DGPU_DISABLE, desired)
            .map_err(AcpiError::IoctlFailed)?;

        if !eco {
            std::thread::sleep(std::time::Duration::from_millis(60));
            gpu_helper::restore_nvidia_after_eco();
        }
        Ok(1)
    }

    /// Returns `Some(true)` if MUX is in Ultimate (dGPU-direct: `gpu_mux_mode == 0`),
    /// `Some(false)` for Hybrid/Standard (`gpu_mux_mode == 1`).
    pub fn get_gpu_mux_ultimate(&self) -> Option<bool> {
        if let Ok(latched) = self.latched_mux_ultimate.lock() {
            if let Some(v) = *latched {
                return Some(v);
            }
        }
        linux_sysfs::read_attr_int(attrs::GPU_MUX_MODE).map(|v| v == 0)
    }

    pub fn set_gpu_mux(&self, ultimate: bool) -> Result<i32, AcpiError> {
        if !linux_sysfs::is_attr_supported(attrs::GPU_MUX_MODE) {
            return Err(AcpiError::IoctlFailed(
                "gpu_mux_mode is not supported by this laptop".to_string(),
            ));
        }
        // SAFETY GUARD 3 (g-helper-linux): never write gpu_mux_mode while dgpu_disable=1
        if linux_sysfs::read_attr_int(attrs::DGPU_DISABLE) == Some(1) {
            return Err(AcpiError::IoctlFailed(
                "SAFETY: Cannot change MUX while dgpu_disable=1".to_string(),
            ));
        }
        let target = if ultimate { 0 } else { 1 };
        linux_sysfs::write_attr_int_all(attrs::GPU_MUX_MODE, target)
            .map_err(AcpiError::IoctlFailed)?;
        if let Ok(mut latched) = self.latched_mux_ultimate.lock() {
            *latched = Some(ultimate);
        }
        Ok(1)
    }

    pub fn get_fan_rpm(&self, fan: FanChannel) -> Option<u32> {
        let idx = match fan {
            FanChannel::Cpu => 1,
            FanChannel::Gpu => 2,
            FanChannel::Mid => 3,
        };
        let hwmon = self.fan_rpm_hwmon.as_ref().or(self.asus_base_hwmon.as_ref())?;
        let rpm = linux_sysfs::read_int(hwmon.join(format!("fan{idx}_input")))?;
        if (0..=15_000).contains(&rpm) {
            Some(rpm as u32)
        } else {
            None
        }
    }

    pub fn get_cpu_temp(&self) -> Option<f32> {
        if let Some(ref dir) = self.cpu_temp_hwmon {
            if let Some(mc) = linux_sysfs::read_int(dir.join("temp1_input")) {
                let c = (mc as f32) / 1000.0;
                if (1.0..=125.0).contains(&c) {
                    return Some(c);
                }
            }
        }
        if let Some(ref dir) = self.asus_base_hwmon {
            if let Some(mc) = linux_sysfs::read_int(dir.join("temp1_input")) {
                let c = (mc as f32) / 1000.0;
                if (1.0..=125.0).contains(&c) {
                    return Some(c);
                }
            }
        }
        // Fallback: /sys/class/thermal/thermal_zone*
        if let Ok(entries) = std::fs::read_dir(linux_sysfs::THERMAL_ROOT) {
            for entry in entries.flatten() {
                let ty = linux_sysfs::read_attr(entry.path().join("type")).unwrap_or_default();
                if ty.contains("x86_pkg_temp") || ty.contains("TCPU") || ty.contains("k10temp") {
                    if let Some(mc) = linux_sysfs::read_int(entry.path().join("temp")) {
                        let c = (mc as f32) / 1000.0;
                        if (1.0..=125.0).contains(&c) {
                            return Some(c);
                        }
                    }
                }
            }
        }
        None
    }

    pub fn get_gpu_temp(&self) -> Option<f32> {
        // Zero-wake guard: don't wake a suspended discrete GPU
        if !gpu_helper::is_dgpu_suspended() {
            if let Some(nv_hwmon) = linux_sysfs::find_hwmon_by_name(&["nvidia"]) {
                if let Some(mc) = linux_sysfs::read_int(nv_hwmon.join("temp1_input")) {
                    let c = (mc as f32) / 1000.0;
                    if (1.0..=120.0).contains(&c) {
                        return Some(c);
                    }
                }
            }
        }
        if let Some(amd_hwmon) = linux_sysfs::find_hwmon_by_name(&["amdgpu"]) {
            if let Some(mc) = linux_sysfs::read_int(amd_hwmon.join("temp1_input")) {
                let c = (mc as f32) / 1000.0;
                if (1.0..=120.0).contains(&c) {
                    return Some(c);
                }
            }
        }
        None
    }

    pub fn get_battery_discharge_watts(&self) -> Option<f32> {
        let bat = self.battery_dir.as_ref()?;
        let status = linux_sysfs::read_attr(bat.join("status")).unwrap_or_default();
        let watts = if let Some(uw) = linux_sysfs::read_int(bat.join("power_now")) {
            (uw as f32) / 1_000_000.0
        } else {
            let ua = linux_sysfs::read_int(bat.join("current_now"))?;
            let uv = linux_sysfs::read_int(bat.join("voltage_now"))?;
            ((ua as f64 * uv as f64) / 1_000_000_000_000.0) as f32
        };
        if status.eq_ignore_ascii_case("Discharging") {
            Some(-watts.abs())
        } else if status.eq_ignore_ascii_case("Charging") {
            Some(watts.abs())
        } else {
            Some(0.0)
        }
    }

    /// Writes an 8-point ASUS fan curve to `asus_custom_fan_curve` hwmon,
    /// using the exact monotonic guard and rounding formula from `g-helper-linux`.
    pub fn set_fan_curve(&self, fan: FanChannel, curve_bytes: &[u8; 16]) -> Result<i32, AcpiError> {
        let Some(ref hwmon) = self.fan_curve_hwmon else {
            return Err(AcpiError::NotConnected);
        };
        let pwm_idx = match fan {
            FanChannel::Cpu => 1,
            FanChannel::Gpu => 2,
            FanChannel::Mid => 3,
        };

        let mut prev_t = 0u8;
        let mut prev_f = 0u8;
        for i in 0..8 {
            prev_t = prev_t.max(curve_bytes[i]);
            prev_f = prev_f.max(curve_bytes[8 + i]);
            let pwm = ((prev_f as i64) * 255 + 99) / 100;
            linux_sysfs::write_int(
                hwmon.join(format!("pwm{pwm_idx}_auto_point{}_temp", i + 1)),
                prev_t as i64,
            )
            .map_err(AcpiError::IoctlFailed)?;
            linux_sysfs::write_int(
                hwmon.join(format!("pwm{pwm_idx}_auto_point{}_pwm", i + 1)),
                pwm.clamp(0, 255),
            )
            .map_err(AcpiError::IoctlFailed)?;
        }
        // pwm_enable=1 commits the curve to EC via asus-wmi
        linux_sysfs::write_int(hwmon.join(format!("pwm{pwm_idx}_enable")), 1)
            .map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    pub fn disable_fan_curve(&self, fan: FanChannel) -> Result<i32, AcpiError> {
        let Some(ref hwmon) = self.fan_curve_hwmon else {
            return Err(AcpiError::NotConnected);
        };
        let pwm_idx = match fan {
            FanChannel::Cpu => 1,
            FanChannel::Gpu => 2,
            FanChannel::Mid => 3,
        };
        linux_sysfs::write_int(hwmon.join(format!("pwm{pwm_idx}_enable")), 2)
            .map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    pub fn set_power_limits(
        &self,
        spl_watts: u16,
        sppt_watts: u16,
        fppt_watts: Option<u16>,
        is_amd_cpu: bool,
    ) -> Result<(), AcpiError> {
        let spl = spl_watts.clamp(5, 175) as i64;
        let sppt = sppt_watts.clamp(spl as u16, 200) as i64;
        let fppt = fppt_watts.map(|f| f.clamp(sppt as u16, 250) as i64);

        let mut any_ok = false;
        if linux_sysfs::write_attr_int_all(attrs::PPT_PL1_SPL, spl).is_ok() {
            any_ok = true;
        }
        if linux_sysfs::write_attr_int_all(attrs::PPT_PL2_SPPT, sppt).is_ok() {
            any_ok = true;
        }
        if let Some(f) = fppt {
            if linux_sysfs::write_attr_int_all(attrs::PPT_FPPT, f).is_ok() {
                any_ok = true;
            }
        }

        // Fallback to bundled `ryzenadj` on AMD laptops if firmware-attributes refused writes
        if !any_ok && is_amd_cpu {
            if let Some(ryzenadj) = gpu_helper::find_ryzenadj() {
                let mut cmd = Command::new(ryzenadj);
                cmd.arg(format!("--stapm-limit={}", spl * 1000))
                    .arg(format!("--slow-limit={}", sppt * 1000));
                if let Some(f) = fppt {
                    cmd.arg(format!("--fast-limit={}", f * 1000));
                }
                if cmd.stdin(Stdio::null()).output().map(|o| o.status.success()).unwrap_or(false) {
                    any_ok = true;
                }
            }
        }

        if any_ok {
            Ok(())
        } else {
            Err(AcpiError::IoctlFailed("PPT power limit write failed".to_string()))
        }
    }

    pub fn set_cpu_temp_limit(&self, temp_c: u8) -> Result<i32, AcpiError> {
        let clamped = temp_c.clamp(70, 98);
        if let Some(ryzenadj) = gpu_helper::find_ryzenadj() {
            let ok = Command::new(ryzenadj)
                .arg(format!("--tctl-temp={clamped}"))
                .stdin(Stdio::null())
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            if ok {
                return Ok(1);
            }
        }
        Ok(0)
    }

    pub fn set_gpu_dynamic_boost(&self, watts: u8) -> Result<i32, AcpiError> {
        if !linux_sysfs::is_attr_supported(attrs::NV_DYNAMIC_BOOST) {
            return Ok(0);
        }
        linux_sysfs::write_attr_int_all(attrs::NV_DYNAMIC_BOOST, watts.clamp(5, 25) as i64)
            .map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    pub fn set_gpu_temp_target(&self, temp_c: u8) -> Result<i32, AcpiError> {
        if !linux_sysfs::is_attr_supported(attrs::NV_TEMP_TARGET) {
            return Ok(0);
        }
        linux_sysfs::write_attr_int_all(attrs::NV_TEMP_TARGET, temp_c.clamp(75, 87) as i64)
            .map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    /// Writes ASUS TUF keyboard power state (`cmd boot awake sleep shutdown`) to `kbd_rgb_state`.
    pub fn set_tuf_keyboard_power(
        &self,
        awake: bool,
        boot: bool,
        sleep: bool,
    ) -> Result<i32, AcpiError> {
        let path = Path::new("/sys/class/leds/asus::kbd_backlight/kbd_rgb_state");
        if !path.exists() {
            return Ok(0);
        }
        let val = format!(
            "1 {} {} {} 0",
            if boot { 1 } else { 0 },
            if awake { 1 } else { 0 },
            if sleep { 1 } else { 0 }
        );
        linux_sysfs::write_attr(path, &val).map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    /// Writes ASUS TUF keyboard RGB mode (`cmd mode R G B speed`) to `kbd_rgb_mode`,
    /// matching `g-helper-linux`'s `SetKeyboardRgbMode`.
    /// Uses `cmd=1` (apply & persist to EC NVRAM) for explicit user-saved modes.
    pub fn set_tuf_keyboard_rgb(
        &self,
        mode: u8,
        r: u8,
        g: u8,
        b: u8,
        speed_idx: u8,
    ) -> Result<i32, AcpiError> {
        self.write_tuf_keyboard_rgb(1, mode, r, g, b, speed_idx)
    }

    /// Fast live-frame RGB write (`cmd=0` = apply immediately in RAM without NVRAM save)
    /// for smooth, zero-flicker software animations (Screen Sync, Audio Pulse, Dual Wave, etc.).
    pub fn set_tuf_keyboard_rgb_live(&self, r: u8, g: u8, b: u8) -> Result<i32, AcpiError> {
        self.write_tuf_keyboard_rgb(0, 0, r, g, b, 1)
    }

    fn write_tuf_keyboard_rgb(
        &self,
        cmd: u8,
        mode: u8,
        r: u8,
        g: u8,
        b: u8,
        speed_idx: u8,
    ) -> Result<i32, AcpiError> {
        let mode_path = Path::new("/sys/class/leds/asus::kbd_backlight/kbd_rgb_mode");
        if mode_path.exists() {
            let val = format!("{cmd} {mode} {r} {g} {b} {speed_idx}");
            linux_sysfs::write_attr(mode_path, &val).map_err(AcpiError::IoctlFailed)?;
            return Ok(1);
        }
        let multi_path = Path::new("/sys/class/leds/asus::kbd_backlight/multi_intensity");
        if multi_path.exists() {
            let val = format!("{r} {g} {b}");
            linux_sysfs::write_attr(multi_path, &val).map_err(AcpiError::IoctlFailed)?;
            return Ok(1);
        }
        Ok(0)
    }

    pub fn set_screen_overdrive(&self, enabled: bool) -> Result<i32, AcpiError> {
        if !linux_sysfs::is_attr_supported(attrs::PANEL_OD) {
            return Ok(0);
        }
        linux_sysfs::write_attr_int_all(attrs::PANEL_OD, if enabled { 1 } else { 0 })
            .map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    pub fn set_miniled(&self, multizone: bool) -> Result<i32, AcpiError> {
        if !linux_sysfs::is_attr_supported(attrs::MINI_LED_MODE) {
            return Ok(0);
        }
        linux_sysfs::write_attr_int_all(attrs::MINI_LED_MODE, if multizone { 1 } else { 0 })
            .map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    pub fn set_fn_lock(&self, enabled: bool) -> Result<i32, AcpiError> {
        let path = Path::new("/sys/devices/platform/asus-nb-wmi/fn_lock");
        if path.exists() {
            let _ = linux_sysfs::write_int(path, if enabled { 1 } else { 0 });
        }
        Ok(1)
    }

    pub fn set_boot_sound(&self, enabled: bool) -> Result<i32, AcpiError> {
        if !linux_sysfs::is_attr_supported(attrs::BOOT_SOUND) {
            return Ok(0);
        }
        linux_sysfs::write_attr_int_all(attrs::BOOT_SOUND, if enabled { 1 } else { 0 })
            .map_err(AcpiError::IoctlFailed)?;
        Ok(1)
    }

    pub fn set_mic_mute_led(&self, muted: bool) -> Result<i32, AcpiError> {
        for cand in [
            "/sys/class/leds/platform::micmute/brightness",
            "/sys/class/leds/asus::micmute/brightness",
        ] {
            if Path::new(cand).exists() {
                let _ = linux_sysfs::write_int(cand, if muted { 1 } else { 0 });
                return Ok(1);
            }
        }
        Ok(0)
    }
}
