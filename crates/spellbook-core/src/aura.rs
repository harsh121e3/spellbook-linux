//! Linux ASUS USB HID & TUF sysfs (`asus::kbd_backlight`) Keyboard RGB controller,
//! matching `utajum/g-helper-linux`'s `Aura.cs` + `LinuxAsusWmi.cs` (`kbd_rgb_mode` / `kbd_rgb_state`).

use std::sync::OnceLock;

use hidapi::HidApi;
use serde::{Deserialize, Serialize};

use crate::acpi::{dev, AsusAcpi};

static HAS_AURA_HID_CACHE: OnceLock<bool> = OnceLock::new();

pub const ASUS_VID: u16 = 0x0B05;
pub const AURA_REPORT_ID: u8 = 0x5D;
pub const INPUT_REPORT_ID: u8 = 0x5A;

pub const AURA_PIDS: &[u16] = &[
    0x1A30, 0x1854, 0x1869, 0x1866, 0x19B6, 0x1822, 0x1837, 0x184A, 0x183D, 0x8502, 0x1807,
    0x17E0, 0x1ABE, 0x1B4C, 0x1B6E, 0x1B2C, 0x8854, 0x1CE7, 0x1CE6, 0x1BF2, 0x1CD7, 0x1CD8,
    0x18C6,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuraMode {
    Static = 0,
    Breathe = 1,
    ColorCycle = 2,
    Rainbow = 3,
    Star = 4,
    Rain = 5,
    Highlight = 6,
    Laser = 7,
    Ripple = 8,
    Strobe = 10,
    Comet = 11,
    Flash = 12,
    Heatmap = 20,
    GpuMode = 21,
    Battery = 23,
    KeypressRipple = 30,
    DualWave = 31,
    TempGradient = 32,
    AmbientSync = 33,
    AudioPulse = 34,
    Aurora = 35,
    Heartbeat = 36,
    Ember = 37,
    CyberFlicker = 38,
    TypingHeat = 39,
}

impl AuraMode {
    pub fn firmware_byte(self) -> u8 {
        match self {
            AuraMode::Static => 0,
            AuraMode::Breathe => 1,
            AuraMode::ColorCycle => 2,
            AuraMode::Rainbow => 3,
            AuraMode::Star => 4,
            AuraMode::Rain => 5,
            AuraMode::Highlight => 6,
            AuraMode::Laser => 7,
            AuraMode::Ripple => 8,
            AuraMode::Strobe => 10,
            AuraMode::Comet => 11,
            AuraMode::Flash => 12,
            AuraMode::Heatmap
            | AuraMode::GpuMode
            | AuraMode::Battery
            | AuraMode::KeypressRipple
            | AuraMode::DualWave
            | AuraMode::TempGradient
            | AuraMode::AmbientSync
            | AuraMode::AudioPulse
            | AuraMode::Aurora
            | AuraMode::Heartbeat
            | AuraMode::Ember
            | AuraMode::CyberFlicker
            | AuraMode::TypingHeat => 0,
        }
    }

    pub fn is_software_driven(self) -> bool {
        matches!(
            self,
            AuraMode::KeypressRipple
                | AuraMode::DualWave
                | AuraMode::TempGradient
                | AuraMode::AmbientSync
                | AuraMode::AudioPulse
                | AuraMode::Aurora
                | AuraMode::Heartbeat
                | AuraMode::Ember
                | AuraMode::CyberFlicker
                | AuraMode::TypingHeat
                | AuraMode::Heatmap
                | AuraMode::GpuMode
                | AuraMode::Battery
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuraSpeed {
    Slow = 0,
    Normal = 1,
    Fast = 2,
}

impl AuraSpeed {
    pub fn firmware_byte(self) -> u8 {
        match self {
            AuraSpeed::Slow => 0xE1,
            AuraSpeed::Normal => 0xEB,
            AuraSpeed::Fast => 0xF5,
        }
    }

    /// Linux `kbd_rgb_mode` speed index (`0 = slow`, `1 = normal`, `2 = fast`).
    pub fn linux_tuf_speed(self) -> u8 {
        match self {
            AuraSpeed::Slow => 0,
            AuraSpeed::Normal => 1,
            AuraSpeed::Fast => 2,
        }
    }

    pub fn decay_duration_ms(self) -> f32 {
        match self {
            AuraSpeed::Slow => 900.0,
            AuraSpeed::Normal => 520.0,
            AuraSpeed::Fast => 260.0,
        }
    }
}

pub fn parse_hex_rgb(hex: &str) -> (u8, u8, u8) {
    let trimmed = hex.trim().trim_start_matches('#');
    if trimmed.len() == 6 {
        if let (Ok(r), Ok(g), Ok(b)) = (
            u8::from_str_radix(&trimmed[0..2], 16),
            u8::from_str_radix(&trimmed[2..4], 16),
            u8::from_str_radix(&trimmed[4..6], 16),
        ) {
            return (r, g, b);
        }
    }
    (218, 185, 255)
}

pub fn lerp_rgb(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let k = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * k).round() as u8 };
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

pub fn build_aura_packet(
    mode: AuraMode,
    speed: AuraSpeed,
    rgb1: (u8, u8, u8),
    rgb2: (u8, u8, u8),
) -> [u8; 17] {
    [
        AURA_REPORT_ID,
        0xB3,
        0x00,
        mode.firmware_byte(),
        rgb1.0,
        rgb1.1,
        rgb1.2,
        speed.firmware_byte(),
        0x00,
        0x00,
        rgb2.0,
        rgb2.1,
        rgb2.2,
        0x00,
        0x00,
        0x00,
        0x00,
    ]
}

pub fn build_brightness_packet(level: u8) -> [u8; 17] {
    let mut pkt = [0u8; 17];
    pkt[0] = INPUT_REPORT_ID;
    pkt[1] = 0xBA;
    pkt[2] = 0xC5;
    pkt[3] = 0xC4;
    pkt[4] = level.clamp(0, 3);
    pkt
}

/// Returns true when the Linux `asus-nb-wmi` TUF keyboard RGB sysfs interface is available.
/// On TUF laptops (e.g. FA607NUQ), using `kbd_rgb_mode` directly avoids conflicting raw HID
/// writes and eliminates per-frame `HidApi::new()` device re-enumeration overhead.
pub fn has_tuf_kbd_sysfs() -> bool {
    std::path::Path::new("/sys/class/leds/asus::kbd_backlight/kbd_rgb_mode").exists()
        || std::path::Path::new("/sys/class/leds/asus::kbd_backlight/multi_intensity").exists()
}

/// Fast-path single static RGB frame push used by software-driven dynamic modes.
pub fn push_live_tuf_rgb(acpi: &AsusAcpi, rgb: (u8, u8, u8)) {
    if acpi.is_connected() && has_tuf_kbd_sysfs() {
        let _ = acpi.set_tuf_keyboard_rgb_live(rgb.0, rgb.1, rgb.2);
        return;
    }

    if has_aura_hid_device() {
        let mode_pkt = build_aura_packet(AuraMode::Static, AuraSpeed::Normal, rgb, (0, 0, 0));
        let mut set_pkt = [0u8; 17];
        set_pkt[0] = AURA_REPORT_ID;
        set_pkt[1] = 0xB5;
        if let Ok(api) = HidApi::new() {
            for info in api.device_list() {
                if info.vendor_id() == ASUS_VID && AURA_PIDS.contains(&info.product_id()) {
                    if let Ok(dev) = info.open_device(&api) {
                        if dev.send_feature_report(&mode_pkt).is_ok() {
                            let _ = dev.send_feature_report(&set_pkt);
                        }
                    }
                }
            }
        }
    }
}

/// Applies Light mode, color, speed, brightness, and power states (`awake`/`boot`/`sleep`)
/// via both Linux TUF sysfs (`asus::kbd_backlight`) and ASUS USB HID (`0x0B05`).
#[allow(clippy::too_many_arguments)]
pub fn apply_aura(
    acpi: &AsusAcpi,
    mode: AuraMode,
    speed: AuraSpeed,
    brightness: u8,
    color1_hex: &str,
    color2_hex: &str,
    awake: bool,
    boot: bool,
    sleep: bool,
) -> Result<(), String> {
    let rgb1 = parse_hex_rgb(color1_hex);
    let rgb2 = parse_hex_rgb(color2_hex);
    let mode_pkt = build_aura_packet(mode, speed, rgb1, rgb2);
    let bright_pkt = build_brightness_packet(brightness);
    let apply_pkt: [u8; 17] = {
        let mut b = [0u8; 17];
        b[0] = AURA_REPORT_ID;
        b[1] = 0xB4;
        b
    };
    let set_pkt: [u8; 17] = {
        let mut b = [0u8; 17];
        b[0] = AURA_REPORT_ID;
        b[1] = 0xB5;
        b
    };

    let use_tuf_sysfs = acpi.is_connected() && has_tuf_kbd_sysfs();

    if !use_tuf_sysfs && has_aura_hid_device() {
        if let Ok(api) = HidApi::new() {
            for info in api.device_list() {
                if info.vendor_id() == ASUS_VID && AURA_PIDS.contains(&info.product_id()) {
                    if let Ok(dev) = info.open_device(&api) {
                        let _ = dev.send_feature_report(&bright_pkt);
                        if dev.send_feature_report(&mode_pkt).is_ok() {
                            let _ = dev.send_feature_report(&set_pkt);
                            let _ = dev.send_feature_report(&apply_pkt);
                        }
                    }
                }
            }
        }
    }

    if acpi.is_connected() {
        let st_res = acpi.set_tuf_keyboard_power(awake, boot, sleep);
        let level = brightness.clamp(0, 3) as i32;
        let br_res = acpi.device_set(dev::TUF_KB_BRIGHTNESS, level);

        let tuf_mode = match mode {
            AuraMode::Static => 0,
            AuraMode::Breathe => 1,
            AuraMode::ColorCycle | AuraMode::Rainbow => 2,
            AuraMode::Strobe => 10,
            _ => 0,
        };
        let rgb_res = if mode.is_software_driven() {
            // Switch controller to live static mode without flashing NVRAM; light_engine drives frames
            acpi.set_tuf_keyboard_rgb_live(rgb1.0, rgb1.1, rgb1.2)
        } else {
            acpi.set_tuf_keyboard_rgb(tuf_mode, rgb1.0, rgb1.1, rgb1.2, speed.linux_tuf_speed())
        };
        crate::light_engine::reset_live_rgb_cache();
        crate::append_log(&format!(
            "Light Linux TUF sysfs: mode={mode:?}({tuf_mode}) rgb=({},{},{}) bright={level} -> state={st_res:?} br={br_res:?} rgb={rgb_res:?}",
            rgb1.0, rgb1.1, rgb1.2
        ));
    }

    Ok(())
}

pub fn set_keyboard_brightness_only(acpi: &AsusAcpi, brightness: u8) {
    let clamped = brightness.clamp(0, 3);
    if acpi.is_connected() && has_tuf_kbd_sysfs() {
        let _ = acpi.device_set(dev::TUF_KB_BRIGHTNESS, clamped as i32);
        return;
    }
    let bright_pkt = build_brightness_packet(clamped);
    if has_aura_hid_device() {
        if let Ok(api) = HidApi::new() {
            for info in api.device_list() {
                if info.vendor_id() == ASUS_VID && AURA_PIDS.contains(&info.product_id()) {
                    if let Ok(dev) = info.open_device(&api) {
                        let _ = dev.send_feature_report(&bright_pkt);
                    }
                }
            }
        }
    }
    if acpi.is_connected() {
        let _ = acpi.device_set(dev::TUF_KB_BRIGHTNESS, clamped as i32);
    }
}

pub fn has_aura_hid_device() -> bool {
    *HAS_AURA_HID_CACHE.get_or_init(|| {
        HidApi::new()
            .map(|api| {
                api.device_list()
                    .any(|d| d.vendor_id() == ASUS_VID && AURA_PIDS.contains(&d.product_id()))
            })
            .unwrap_or(false)
    })
}

pub fn set_fn_lock_hid(enabled: bool) -> bool {
    let val = if enabled { 1 } else { 0 };
    let mut pkt64 = [0u8; 64];
    pkt64[0] = INPUT_REPORT_ID;
    pkt64[1] = 0xD0;
    pkt64[2] = 0x4E;
    pkt64[3] = val;

    let mut pkt16 = [0u8; 16];
    pkt16[0] = INPUT_REPORT_ID;
    pkt16[1] = 0xD0;
    pkt16[2] = 0x4E;
    pkt16[3] = val;

    let mut sent = false;
    if let Ok(api) = HidApi::new() {
        for info in api.device_list() {
            if info.vendor_id() == ASUS_VID
                && (AURA_PIDS.contains(&info.product_id()) || info.usage_page() == 0xFF31)
            {
                if let Ok(dev) = info.open_device(&api) {
                    if dev.send_feature_report(&pkt64).is_ok()
                        || dev.send_feature_report(&pkt16).is_ok()
                        || dev.write(&pkt64).is_ok()
                        || dev.write(&pkt16).is_ok()
                    {
                        sent = true;
                    }
                }
            }
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aura_packet_encodes_rgb_and_speed() {
        let pkt = build_aura_packet(
            AuraMode::Breathe,
            AuraSpeed::Fast,
            (0xDA, 0xB9, 0xFF),
            (0x77, 0xF3, 0xFB),
        );
        assert_eq!(pkt[0], AURA_REPORT_ID);
        assert_eq!(pkt[1], 0xB3);
        assert_eq!(pkt[3], 1);
        assert_eq!((pkt[4], pkt[5], pkt[6]), (0xDA, 0xB9, 0xFF));
        assert_eq!(pkt[7], 0xF5);
        assert_eq!((pkt[10], pkt[11], pkt[12]), (0x77, 0xF3, 0xFB));
    }

    #[test]
    fn lerp_rgb_interpolates_primary_and_secondary() {
        assert_eq!(lerp_rgb((255, 255, 255), (255, 0, 0), 0.0), (255, 255, 255));
        assert_eq!(lerp_rgb((255, 255, 255), (255, 0, 0), 1.0), (255, 0, 0));
        assert_eq!(lerp_rgb((0, 100, 200), (100, 200, 0), 0.5), (50, 150, 100));
    }

    #[test]
    fn parse_hex_handles_invalid_gracefully() {
        assert_eq!(parse_hex_rgb("#E6B84C"), (0xE6, 0xB8, 0x4C));
        assert_eq!(parse_hex_rgb("invalid"), (218, 185, 255));
    }
}
