//! Linux ASUS hardware Fn-key / M-key event listener ported from `utajum/g-helper-linux`
//! (`LinuxAsusWmi.cs` `FindAsusInputDevices` + `ReadEventsFromStream`).
//!
//! Reads Linux `evdev` 24-byte `struct input_event` frames from `/dev/input/event*`
//! for `Asus WMI hotkeys`, `Asus Keyboard`, and `Vendor=0b05` HID devices, matching both
//! `EV_MSC`/`MSC_SCAN` (which equal Windows WMI codes!) and `EV_KEY` codes.

use std::fs::{self, File};
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::append_log;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsusHwEvent {
    BacklightDown,
    BacklightUp,
    BacklightCycle,
    LightModePrev,
    LightModeNext,
    CycleVisual,
    CyclePerformance,
    ToggleApp,
    TouchpadToggled,
    FnLockToggled,
    WinLockToggled,
    ScreenBrightnessDown,
    ScreenBrightnessUp,
    ChargerEvent,
    PowerStateNotice,
    MicMuteKey,
    CalculatorKey,
    ScreenshotKey,
    Unknown(i32),
}

impl AsusHwEvent {
    pub fn from_event_id(id: i32) -> Self {
        match id {
            197 => Self::BacklightDown,
            196 => Self::BacklightUp,
            198 | 199 => Self::BacklightCycle,
            178 => Self::LightModePrev,
            179 | 94 => Self::LightModeNext,
            138 => Self::CycleVisual,
            174 | 153 | 93 | 157 => Self::CyclePerformance,
            56 | 134 | 139 => Self::ToggleApp,
            107 => Self::TouchpadToggled,
            78 => Self::FnLockToggled,
            79 => Self::WinLockToggled,
            16 => Self::ScreenBrightnessDown,
            32 => Self::ScreenBrightnessUp,
            123 => Self::ChargerEvent,
            87 | 88 | 207 => Self::PowerStateNotice,
            122 | 124 => Self::MicMuteKey,
            181 => Self::CalculatorKey,
            42 => Self::ScreenshotKey,
            other => Self::Unknown(other),
        }
    }
}

fn map_linux_keycode_to_event_id(code: u16) -> i32 {
    match code {
        148 | 190 => 56,    // KEY_PROG1 -> M4 / Armoury Crate
        202 => 179,         // KEY_PROG3 -> Fn+F4 Aura mode
        203 => 174,         // KEY_PROG4 -> Fn+F5 Performance cycle
        229 => 197,         // KEY_KBDILLUMDOWN
        230 => 196,         // KEY_KBDILLUMUP
        530 => 107,         // KEY_TOUCHPAD_TOGGLE
        224 => 16,          // KEY_BRIGHTNESSDOWN
        225 => 32,          // KEY_BRIGHTNESSUP
        407 => 78,          // KEY_FN_ESC
        248 | 505 => 124,   // KEY_MICMUTE
        634 => 42,          // KEY_SELECTIVE_SCREENSHOT (Fn+F6 on ASUS TUF/ROG)
        _ => -1,
    }
}

fn map_scancode_to_event_id(scan: i32) -> i32 {
    match scan {
        42 | 56 | 139 | 179 | 174 | 196 | 197 | 107 | 16 | 32 | 78 | 124 | 138 => scan,
        _ => -1,
    }
}

fn find_asus_input_devices() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(content) = fs::read_to_string("/proc/bus/input/devices") else {
        return out;
    };
    for section in content.split("\n\n") {
        let lower = section.to_ascii_lowercase();
        let is_asus = lower.contains("asus") || lower.contains("vendor=0b05");
        if !is_asus {
            continue;
        }
        let is_kb = lower.contains("keyboard") || lower.contains("vendor=0b05");
        let is_wmi = lower.contains("wmi") || lower.contains("hotkeys");
        if !(is_kb || is_wmi) {
            continue;
        }
        for line in section.lines() {
            if let Some(handlers) = line.strip_prefix("H: Handlers=") {
                for tok in handlers.split_whitespace() {
                    if tok.starts_with("event") {
                        let path = format!("/dev/input/{tok}");
                        if !out.contains(&path) {
                            if is_kb && !is_wmi {
                                out.insert(0, path);
                            } else {
                                out.push(path);
                            }
                        }
                    }
                }
            }
        }
    }
    out
}

pub fn start_listener<F>(on_event: F)
where
    F: Fn(AsusHwEvent, i32) + Send + Sync + 'static,
{
    let callback = Arc::new(on_event);
    let dedup: Arc<Mutex<Option<(i32, Instant)>>> = Arc::new(Mutex::new(None));

    let devices = find_asus_input_devices();
    if devices.is_empty() {
        append_log("ASUS evdev hotkey listener: no readable ASUS input devices found");
        return;
    }

    for dev_path in devices {
        let cb = callback.clone();
        let dd = dedup.clone();
        let _ = std::thread::Builder::new()
            .name(format!("spellbook-evdev-{}", dev_path.rsplit('/').next().unwrap_or("ev")))
            .spawn(move || {
                let Ok(mut file) = File::open(&dev_path) else {
                    append_log(&format!(
                        "ASUS evdev listener: cannot open {dev_path} (install 90-spellbook.rules for non-root hotkeys)"
                    ));
                    return;
                };
                append_log(&format!("Listening for ASUS hardware hotkeys on {dev_path}"));
                let mut buf = [0u8; 24];
                let mut pending_scan: i32 = -1;
                while file.read_exact(&mut buf).is_ok() {
                    let ev_type = u16::from_ne_bytes([buf[16], buf[17]]);
                    let ev_code = u16::from_ne_bytes([buf[18], buf[19]]);
                    let ev_val = i32::from_ne_bytes([buf[20], buf[21], buf[22], buf[23]]);

                    // EV_MSC (4) / MSC_SCAN (4)
                    if ev_type == 4 && ev_code == 4 {
                        pending_scan = ev_val;
                        continue;
                    }
                    // EV_KEY (1), press (1)
                    if ev_type == 1 && ev_val == 1 {
                        let mut eid = if pending_scan >= 0 {
                            map_scancode_to_event_id(pending_scan)
                        } else {
                            -1
                        };
                        if eid < 0 {
                            eid = map_linux_keycode_to_event_id(ev_code);
                        }
                        pending_scan = -1;
                        if eid > 0 {
                            dispatch_dedup(&dd, &*cb, eid, &dev_path);
                        }
                    } else if ev_type == 1 && ev_val == 0 {
                        pending_scan = -1;
                    }
                }
            });
    }
}

fn dispatch_dedup<F>(
    dedup: &Mutex<Option<(i32, Instant)>>,
    cb: &F,
    event_id: i32,
    source: &str,
) where
    F: Fn(AsusHwEvent, i32),
{
    let now = Instant::now();
    let mapped = AsusHwEvent::from_event_id(event_id);
    let dedup_ms = if mapped == AsusHwEvent::ToggleApp {
        450
    } else {
        140
    };
    if let Ok(mut guard) = dedup.lock() {
        if let Some((prev_id, prev_ts)) = *guard {
            if prev_id == event_id && now.duration_since(prev_ts) < Duration::from_millis(dedup_ms) {
                return;
            }
        }
        *guard = Some((event_id, now));
    }
    append_log(&format!("ASUS {source} event: id={event_id} -> {mapped:?}"));
    cb(mapped, event_id);
}
