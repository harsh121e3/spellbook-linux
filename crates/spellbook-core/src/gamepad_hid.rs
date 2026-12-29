//! Native Linux Gamepad & Pro-Controller Scanner + Live Background `/dev/input/js*` & HID Monitor.
//!
//! On Linux WebKitGTK, `navigator.getGamepads()` is unimplemented, so this module provides a
//! zero-root native `/dev/input/js*` Linux Joystick API reader (standard `JSIOCGAXMAP` +
//! `JSIOCGBTNMAP` mapping every USB & Bluetooth controller — Xbox, DualSense, DualShock,
//! Switch Pro, Cosmic Byte, 8BitDo, GameSir, ROG Raikiri — into the W3C Standard Gamepad layout)
//! alongside the raw `hidapi` vendor macro watcher.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::linux_sysfs;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct HidGamepadButton {
    pub pressed: bool,
    pub value: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HidGamepadInfo {
    pub path_key: String,
    pub product_name: String,
    pub manufacturer: String,
    pub vendor_id: String,
    pub product_id: String,
    pub family: String,
    pub connection_hint: String,
    pub usage_page: u16,
    pub usage: u16,
    pub known_macros: Vec<String>,
    pub raw_report_hex: Option<String>,
    pub active_hid_signals: Vec<String>,
    #[serde(default)]
    pub is_linux_js: bool,
    #[serde(default)]
    pub js_index: Option<u32>,
    #[serde(default)]
    pub timestamp_ms: u64,
    #[serde(default)]
    pub buttons: Vec<HidGamepadButton>,
    #[serde(default)]
    pub axes: Vec<f32>,
}

#[derive(Debug, Clone)]
struct LiveHidState {
    raw_hex: Option<String>,
    active_signals: Vec<(String, Instant)>,
    last_packet_at: Option<Instant>,
}

#[derive(Debug, Clone)]
struct LiveJsSnapshot {
    js_index: u32,
    name: String,
    vid: u16,
    pid: u16,
    is_bt: bool,
    buttons: Vec<HidGamepadButton>,
    axes: Vec<f32>,
    timestamp_ms: u64,
}

static LIVE_HID_STATES: LazyLock<Mutex<HashMap<String, LiveHidState>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static LIVE_JS_STATES: LazyLock<Mutex<HashMap<u32, LiveJsSnapshot>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static WATCHER_STARTED: AtomicBool = AtomicBool::new(false);

const KNOWN_CONTROLLER_VIDS: &[u16] = &[
    0x045E, // Microsoft Xbox / Elite + Cosmic Byte / Pro XInput PIDs (e.g. 0xA2B3)
    0x054C, // Sony DualShock / DualSense / Edge
    0x057E, // Nintendo Switch Pro / Joy-Con
    0x2DC8, // 8BitDo
    0x1532, // Razer Wolverine / Raiju
    0x3537, // GameSir
    0x2F24, // Flydigi
    0x20D6, // PowerA
    0x0F0D, // Hori
    0x10F5, // Turtle Beach
    0x0E6F, // PDP
    0x24C6, // PowerA / Thrustmaster
    0x2563, // ShanWan / Cosmic Byte / EvoFox
    0x0079, // DragonRise / Generic Gamepad
];

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn classify_controller(vid: u16, pid: u16, name: &str) -> (&'static str, String, Vec<String>) {
    let lower = name.to_lowercase();
    match (vid, pid) {
        (0x045E, 0xA2B3) => (
            "pro-macro",
            "Cosmic Byte Pro Macro Controller".to_string(),
            vec![
                "M1 (Back Left)".into(),
                "M2 (Back Right)".into(),
                "M3 / Macro".into(),
                "M4 / Turbo".into(),
                "Profile / LED".into(),
                "Guide".into(),
            ],
        ),
        (0x045E, 0x02E3 | 0x0B00 | 0x0B05 | 0x0B22) => (
            "xbox-elite",
            if lower.contains("hid") || lower.contains("usb") {
                "Xbox Elite Wireless Controller".to_string()
            } else {
                name.to_string()
            },
            vec![
                "P1 (Upper-L)".into(),
                "P2 (Lower-L)".into(),
                "P3 (Upper-R)".into(),
                "P4 (Lower-R)".into(),
                "Profile".into(),
                "Guide".into(),
            ],
        ),
        (0x045E, _) => {
            if lower.contains("elite") {
                (
                    "xbox-elite",
                    name.to_string(),
                    vec![
                        "P1 (Upper-L)".into(),
                        "P2 (Lower-L)".into(),
                        "P3 (Upper-R)".into(),
                        "P4 (Lower-R)".into(),
                        "Profile".into(),
                        "Guide".into(),
                    ],
                )
            } else {
                ("xbox", name.to_string(), vec!["Guide".into(), "Share".into()])
            }
        }
        (0x054C, 0x0DF2) => (
            "dualsense-edge",
            "PlayStation DualSense Edge".to_string(),
            vec![
                "LB Back Paddle".into(),
                "RB Back Paddle".into(),
                "Fn-Left".into(),
                "Fn-Right".into(),
                "Touchpad".into(),
                "Mic Mute".into(),
                "PS".into(),
            ],
        ),
        (0x054C, _) => (
            "playstation",
            if lower.contains("hid") {
                "PlayStation DualSense / DualShock".to_string()
            } else {
                name.to_string()
            },
            vec!["Touchpad".into(), "Mic Mute".into(), "PS".into()],
        ),
        (0x057E, _) => (
            "nintendo",
            if lower.contains("hid") {
                "Nintendo Switch Pro Controller".to_string()
            } else {
                name.to_string()
            },
            vec!["Capture".into(), "Home".into()],
        ),
        (0x0B05, 0x1AA8 | 0x1AA9 | 0x1ABA | 0x1ABB) => (
            "rog-raikiri",
            "ASUS ROG Raikiri Pro".to_string(),
            vec![
                "M1 (Back L1)".into(),
                "M2 (Back L2)".into(),
                "M3 (Back R1)".into(),
                "M4 (Back R2)".into(),
                "OLED / Profile".into(),
            ],
        ),
        (0x2DC8, _) => (
            "8bitdo",
            name.to_string(),
            vec![
                "P1 (Left Paddle)".into(),
                "P2 (Right Paddle)".into(),
                "Star / Turbo".into(),
                "Profile".into(),
            ],
        ),
        (0x1532, _) => (
            "razer",
            name.to_string(),
            vec![
                "M1 (Claw L)".into(),
                "M2 (Claw R)".into(),
                "M3 (Back L1)".into(),
                "M4 (Back L2)".into(),
                "M5 (Back R1)".into(),
                "M6 (Back R2)".into(),
            ],
        ),
        (0x3537 | 0x2F24 | 0x20D6 | 0x10F5 | 0x2563, _) => (
            "pro-macro",
            name.to_string(),
            vec![
                "M1 (Back Left)".into(),
                "M2 (Back Right)".into(),
                "M3".into(),
                "M4".into(),
                "Turbo / Macro".into(),
            ],
        ),
        _ => {
            if lower.contains("cosmic")
                || lower.contains("lumora")
                || lower.contains("stellaris")
                || lower.contains("ares")
                || lower.contains("blitz")
            {
                (
                    "pro-macro",
                    name.to_string(),
                    vec![
                        "M1 (Back Left)".into(),
                        "M2 (Back Right)".into(),
                        "M3 / Macro".into(),
                        "M4 / Turbo".into(),
                    ],
                )
            } else if lower.contains("dualsense")
                || lower.contains("dualshock")
                || lower.contains("playstation")
            {
                (
                    "playstation",
                    name.to_string(),
                    vec!["Touchpad".into(), "Mic Mute".into(), "PS".into()],
                )
            } else if lower.contains("nintendo") || lower.contains("switch") {
                ("nintendo", name.to_string(), vec!["Capture".into(), "Home".into()])
            } else if lower.contains("xbox") || lower.contains("x-box") {
                ("xbox", name.to_string(), vec!["Guide".into(), "Share".into()])
            } else {
                (
                    "pro-macro",
                    name.to_string(),
                    vec![
                        "M1".into(),
                        "M2".into(),
                        "M3".into(),
                        "M4".into(),
                        "Guide".into(),
                    ],
                )
            }
        }
    }
}

fn is_controller_hid(
    vid: u16,
    _pid: u16,
    usage_page: u16,
    usage: u16,
    pname_lower: &str,
) -> bool {
    let is_standard_gamepad = usage_page == 0x01 && (usage == 0x05 || usage == 0x04);
    let is_vendor_or_consumer_macro =
        (usage_page >= 0xFF00 || usage_page == 0x0C) && KNOWN_CONTROLLER_VIDS.contains(&vid);

    if vid == 0x0B05 && !is_standard_gamepad {
        return pname_lower.contains("raikiri")
            || pname_lower.contains("gamepad")
            || pname_lower.contains("controller");
    }

    is_standard_gamepad || is_vendor_or_consumer_macro
}

// =============================================================================
// Native Linux `/dev/input/js*` Joystick Watcher (zero-root via systemd uaccess)
// =============================================================================

const JSIOCGAXES: libc::c_ulong = 0x8001_6A11;
const JSIOCGBUTTONS: libc::c_ulong = 0x8001_6A12;
const JSIOCGNAME_128: libc::c_ulong = 0x8080_6A13;
const JSIOCGAXMAP: libc::c_ulong = 0x8040_6A32;
const JSIOCGBTNMAP: libc::c_ulong = 0x8400_6A34;

struct OpenJsDev {
    file: File,
    js_index: u32,
    name: String,
    vid: u16,
    pid: u16,
    is_bt: bool,
    num_axes: usize,
    num_buttons: usize,
    axmap: [u8; 64],
    btnmap: [u16; 512],
    has_axmap: bool,
    has_btnmap: bool,
    raw_axes: [f32; 64],
    raw_buttons: [bool; 64],
    last_ts_ms: u64,
}

impl OpenJsDev {
    fn open(js_index: u32) -> Option<Self> {
        let path = format!("/dev/input/js{js_index}");
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(&path)
            .ok()?;
        let fd = file.as_raw_fd();

        let mut num_axes: u8 = 0;
        let mut num_buttons: u8 = 0;
        let mut name_buf = [0u8; 128];
        let mut axmap = [0u8; 64];
        let mut btnmap = [0u16; 512];

        unsafe {
            let _ = libc::ioctl(fd, JSIOCGAXES as _, &mut num_axes as *mut u8);
            let _ = libc::ioctl(fd, JSIOCGBUTTONS as _, &mut num_buttons as *mut u8);
            let _ = libc::ioctl(fd, JSIOCGNAME_128 as _, name_buf.as_mut_ptr());
        }
        let has_axmap =
            unsafe { libc::ioctl(fd, JSIOCGAXMAP as _, axmap.as_mut_ptr()) } >= 0;
        let has_btnmap =
            unsafe { libc::ioctl(fd, JSIOCGBTNMAP as _, btnmap.as_mut_ptr()) } >= 0;

        let nul_pos = name_buf.iter().position(|&b| b == 0).unwrap_or(name_buf.len());
        let name = String::from_utf8_lossy(&name_buf[..nul_pos])
            .trim()
            .to_string();
        let name = if name.is_empty() {
            format!("Linux Gamepad #{js_index}")
        } else {
            name
        };

        let sys_id = Path::new("/sys/class/input")
            .join(format!("js{js_index}"))
            .join("device")
            .join("id");
        let vid = linux_sysfs::read_attr(sys_id.join("vendor"))
            .and_then(|s| u16::from_str_radix(s.trim(), 16).ok())
            .unwrap_or(0);
        let pid = linux_sysfs::read_attr(sys_id.join("product"))
            .and_then(|s| u16::from_str_radix(s.trim(), 16).ok())
            .unwrap_or(0);
        let bustype = linux_sysfs::read_attr(sys_id.join("bustype")).unwrap_or_default();
        let is_bt = bustype.trim().eq_ignore_ascii_case("0005");

        let mut dev = Self {
            file,
            js_index,
            name,
            vid,
            pid,
            is_bt,
            num_axes: (num_axes as usize).min(64),
            num_buttons: (num_buttons as usize).min(64),
            axmap,
            btnmap,
            has_axmap,
            has_btnmap,
            raw_axes: [0.0; 64],
            raw_buttons: [false; 64],
            last_ts_ms: now_ms(),
        };
        // Initialize analog trigger axes resting at -1.0 when mapped to ABS_Z/ABS_RZ
        if dev.has_axmap {
            let has_rx = dev.axmap[..dev.num_axes].contains(&3);
            let has_ry = dev.axmap[..dev.num_axes].contains(&4);
            for i in 0..dev.num_axes {
                if (dev.axmap[i] == 2 && has_rx) || (dev.axmap[i] == 5 && has_ry) {
                    dev.raw_axes[i] = -1.0;
                }
            }
        }
        Some(dev)
    }

    /// Drains all pending 8-byte `js_event` frames. Returns `false` if device disconnected.
    fn drain_events(&mut self) -> bool {
        let mut buf = [0u8; 8];
        loop {
            match self.file.read(&mut buf) {
                Ok(8) => {
                    let value = i16::from_ne_bytes([buf[4], buf[5]]);
                    let ev_type = buf[6] & !0x80; // strip JS_EVENT_INIT
                    let number = buf[7] as usize;
                    if ev_type == 1 && number < self.raw_buttons.len() {
                        self.raw_buttons[number] = value != 0;
                        self.last_ts_ms = now_ms();
                    } else if ev_type == 2 && number < self.raw_axes.len() {
                        let norm = (value as f32 / 32767.0).clamp(-1.0, 1.0);
                        self.raw_axes[number] = norm;
                        self.last_ts_ms = now_ms();
                    }
                }
                Ok(0) => return false,
                Ok(_) => break,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => return false,
            }
        }
        true
    }

    /// Converts raw Linux joystick axes & buttons into W3C Standard Gamepad layout
    /// (`17+` buttons and `4` stick axes `[LX, LY, RX, RY]`).
    fn to_snapshot(&self) -> LiveJsSnapshot {
        let mut std_btns = vec![HidGamepadButton::default(); 17];
        let mut extra_btns: Vec<HidGamepadButton> = Vec::new();
        let mut lx = 0.0f32;
        let mut ly = 0.0f32;
        let mut rx = 0.0f32;
        let mut ry = 0.0f32;

        // 1. Map axes via JSIOCGAXMAP (ABS_* codes) or standard Xbox fallback
        if self.has_axmap {
            let has_rx = self.axmap[..self.num_axes].contains(&3);
            let has_ry = self.axmap[..self.num_axes].contains(&4);
            for i in 0..self.num_axes {
                let v = self.raw_axes[i];
                match self.axmap[i] {
                    0 => lx = v, // ABS_X
                    1 => ly = v, // ABS_Y
                    2 => {
                        // ABS_Z: Left Trigger on xpad/DualSense (when ABS_RX exists), else RX
                        if has_rx {
                            let trig = ((v + 1.0) * 0.5).clamp(0.0, 1.0);
                            std_btns[6] = HidGamepadButton {
                                pressed: trig > 0.12,
                                value: trig,
                            };
                        } else {
                            rx = v;
                        }
                    }
                    3 => rx = v, // ABS_RX
                    4 => ry = v, // ABS_RY
                    5 => {
                        // ABS_RZ: Right Trigger (when ABS_RY exists), else RY
                        if has_ry {
                            let trig = ((v + 1.0) * 0.5).clamp(0.0, 1.0);
                            std_btns[7] = HidGamepadButton {
                                pressed: trig > 0.12,
                                value: trig,
                            };
                        } else {
                            ry = v;
                        }
                    }
                    16 => {
                        // ABS_HAT0X -> D-Pad Left (14) / Right (15)
                        if v < -0.5 {
                            std_btns[14] = HidGamepadButton { pressed: true, value: 1.0 };
                        } else if v > 0.5 {
                            std_btns[15] = HidGamepadButton { pressed: true, value: 1.0 };
                        }
                    }
                    17 => {
                        // ABS_HAT0Y -> D-Pad Up (12) / Down (13)
                        if v < -0.5 {
                            std_btns[12] = HidGamepadButton { pressed: true, value: 1.0 };
                        } else if v > 0.5 {
                            std_btns[13] = HidGamepadButton { pressed: true, value: 1.0 };
                        }
                    }
                    _ => {}
                }
            }
        } else {
            lx = self.raw_axes[0];
            ly = self.raw_axes[1];
            if self.num_axes >= 8 {
                let lt = ((self.raw_axes[2] + 1.0) * 0.5).clamp(0.0, 1.0);
                let rt = ((self.raw_axes[5] + 1.0) * 0.5).clamp(0.0, 1.0);
                std_btns[6] = HidGamepadButton { pressed: lt > 0.12, value: lt };
                std_btns[7] = HidGamepadButton { pressed: rt > 0.12, value: rt };
                rx = self.raw_axes[3];
                ry = self.raw_axes[4];
                if self.raw_axes[6] < -0.5 {
                    std_btns[14] = HidGamepadButton { pressed: true, value: 1.0 };
                } else if self.raw_axes[6] > 0.5 {
                    std_btns[15] = HidGamepadButton { pressed: true, value: 1.0 };
                }
                if self.raw_axes[7] < -0.5 {
                    std_btns[12] = HidGamepadButton { pressed: true, value: 1.0 };
                } else if self.raw_axes[7] > 0.5 {
                    std_btns[13] = HidGamepadButton { pressed: true, value: 1.0 };
                }
            } else {
                rx = self.raw_axes[2];
                ry = self.raw_axes[3];
            }
        }

        // 2. Map buttons via JSIOCGBTNMAP (BTN_* codes) or standard Xbox order
        for i in 0..self.num_buttons {
            let down = self.raw_buttons[i];
            let btn_state = HidGamepadButton {
                pressed: down,
                value: if down { 1.0 } else { 0.0 },
            };
            let target_idx = if self.has_btnmap {
                match self.btnmap[i] {
                    304 => Some(0),  // BTN_SOUTH (A / Cross)
                    305 => Some(1),  // BTN_EAST (B / Circle)
                    308 => Some(2),  // BTN_WEST (X / Square)
                    307 => Some(3),  // BTN_NORTH (Y / Triangle)
                    310 => Some(4),  // BTN_TL (LB / L1)
                    311 => Some(5),  // BTN_TR (RB / R1)
                    312 => Some(6),  // BTN_TL2 (LT / L2 digital)
                    313 => Some(7),  // BTN_TR2 (RT / R2 digital)
                    314 => Some(8),  // BTN_SELECT (View / Create)
                    315 => Some(9),  // BTN_START (Menu / Options)
                    317 => Some(10), // BTN_THUMBL (L3)
                    318 => Some(11), // BTN_THUMBR (R3)
                    544 => Some(12), // BTN_DPAD_UP
                    545 => Some(13), // BTN_DPAD_DOWN
                    546 => Some(14), // BTN_DPAD_LEFT
                    547 => Some(15), // BTN_DPAD_RIGHT
                    316 => Some(16), // BTN_MODE (Guide / PS / Home)
                    _ => None,
                }
            } else {
                match i {
                    0 => Some(0),
                    1 => Some(1),
                    2 => Some(2),
                    3 => Some(3),
                    4 => Some(4),
                    5 => Some(5),
                    6 => Some(8),
                    7 => Some(9),
                    8 => Some(16),
                    9 => Some(10),
                    10 => Some(11),
                    _ => None,
                }
            };

            if let Some(idx) = target_idx {
                // Preserve analog trigger value if axis already provided > 0
                if (idx == 6 || idx == 7) && !down && std_btns[idx].value > 0.0 {
                    continue;
                }
                if down || !std_btns[idx].pressed {
                    std_btns[idx] = btn_state;
                }
            } else {
                extra_btns.push(btn_state);
            }
        }
        std_btns.extend(extra_btns);

        LiveJsSnapshot {
            js_index: self.js_index,
            name: self.name.clone(),
            vid: self.vid,
            pid: self.pid,
            is_bt: self.is_bt,
            buttons: std_btns,
            axes: vec![lx, ly, rx, ry],
            timestamp_ms: self.last_ts_ms,
        }
    }
}

fn spawn_linux_js_watcher() {
    let _ = std::thread::Builder::new()
        .name("spellbook-linux-js".into())
        .spawn(|| {
            let mut open_js: HashMap<u32, OpenJsDev> = HashMap::new();
            let mut last_scan = Instant::now() - Duration::from_secs(10);

            loop {
                if last_scan.elapsed() >= Duration::from_millis(1200) {
                    last_scan = Instant::now();
                    let mut present = HashSet::new();
                    if let Ok(entries) = fs::read_dir("/dev/input") {
                        for entry in entries.flatten() {
                            let fname = entry.file_name().to_string_lossy().to_string();
                            if let Some(num_str) = fname.strip_prefix("js") {
                                if let Ok(idx) = num_str.parse::<u32>() {
                                    present.insert(idx);
                                    if !open_js.contains_key(&idx) {
                                        if let Some(dev) = OpenJsDev::open(idx) {
                                            open_js.insert(idx, dev);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    open_js.retain(|idx, _| present.contains(idx));
                }

                let mut dead = Vec::new();
                for (&idx, dev) in open_js.iter_mut() {
                    if !dev.drain_events() {
                        dead.push(idx);
                    }
                }
                for idx in dead {
                    open_js.remove(&idx);
                }

                if let Ok(mut map) = LIVE_JS_STATES.lock() {
                    map.clear();
                    for (&idx, dev) in &open_js {
                        map.insert(idx, dev.to_snapshot());
                    }
                }

                std::thread::sleep(Duration::from_millis(if open_js.is_empty() { 350 } else { 12 }));
            }
        });
}

/// Starts both the native Linux `/dev/input/js*` joystick monitor and the raw HID macro monitor.
pub fn ensure_hid_watcher_started() {
    if WATCHER_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    spawn_linux_js_watcher();

    let _ = std::thread::Builder::new()
        .name("spellbook-gamepad-hid".into())
        .spawn(|| {
            let mut open_devs: HashMap<String, (hidapi::HidDevice, Vec<u8>)> = HashMap::new();
            let mut last_rescan = Instant::now() - Duration::from_secs(10);

            loop {
                if last_rescan.elapsed() >= Duration::from_millis(2500) {
                    last_rescan = Instant::now();
                    if let Ok(api) = hidapi::HidApi::new() {
                        let mut alive_keys = HashSet::new();
                        for info in api.device_list() {
                            let vid = info.vendor_id();
                            let pid = info.product_id();
                            let up = info.usage_page();
                            let u = info.usage();
                            let pname_lower =
                                info.product_string().unwrap_or_default().to_lowercase();
                            if !is_controller_hid(vid, pid, up, u, &pname_lower) {
                                continue;
                            }
                            let key = format!("{:04X}:{:04X}:{:04X}:{:04X}", vid, pid, up, u);
                            alive_keys.insert(key.clone());
                            if !open_devs.contains_key(&key) {
                                if let Ok(dev) = info.open_device(&api) {
                                    let _ = dev.set_blocking_mode(false);
                                    open_devs.insert(key, (dev, Vec::new()));
                                }
                            }
                        }
                        open_devs.retain(|k, _| alive_keys.contains(k));
                    }
                }

                let now = Instant::now();
                let mut buf = [0u8; 64];
                for (key, (dev, baseline)) in open_devs.iter_mut() {
                    if let Ok(n) = dev.read(&mut buf) {
                        if n > 0 {
                            let slice = &buf[..n.min(24)];
                            let hex = slice
                                .iter()
                                .map(|b| format!("{:02X}", b))
                                .collect::<Vec<_>>()
                                .join(" ");

                            let mut new_sigs = Vec::new();
                            if baseline.is_empty() {
                                *baseline = slice.to_vec();
                            } else {
                                let len = baseline.len().min(slice.len());
                                for i in 0..len {
                                    let diff = slice[i] ^ baseline[i];
                                    if diff != 0 {
                                        for bit in 0..8 {
                                            if (diff & (1 << bit)) != 0
                                                && (slice[i] & (1 << bit)) != 0
                                            {
                                                new_sigs.push(format!("HID B{}·b{}", i, bit));
                                            }
                                        }
                                    }
                                }
                            }

                            if let Ok(mut map) = LIVE_HID_STATES.lock() {
                                let st = map.entry(key.clone()).or_insert_with(|| LiveHidState {
                                    raw_hex: None,
                                    active_signals: Vec::new(),
                                    last_packet_at: None,
                                });
                                st.raw_hex = Some(hex);
                                st.last_packet_at = Some(now);
                                for sig in new_sigs {
                                    st.active_signals.retain(|(s, _)| s != &sig);
                                    st.active_signals.push((sig, now));
                                }
                            }
                        }
                    }
                }

                if let Ok(mut map) = LIVE_HID_STATES.lock() {
                    for st in map.values_mut() {
                        st.active_signals.retain(|(_, ts)| {
                            now.duration_since(*ts) < Duration::from_millis(450)
                        });
                    }
                }

                std::thread::sleep(Duration::from_millis(if open_devs.is_empty() {
                    400
                } else {
                    8
                }));
            }
        });
}

/// Enumerate connected Linux `/dev/input/js*` gamepads + companion HID macro interfaces.
pub fn scan_hid_gamepads() -> Vec<HidGamepadInfo> {
    ensure_hid_watcher_started();

    let live_snapshot: HashMap<String, LiveHidState> = LIVE_HID_STATES
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();
    let js_snapshot: HashMap<u32, LiveJsSnapshot> = LIVE_JS_STATES
        .lock()
        .map(|m| m.clone())
        .unwrap_or_default();

    let mut grouped: HashMap<(u16, u16), HidGamepadInfo> = HashMap::new();

    // 1. Populate live Linux `/dev/input/js*` controllers first (works on WebKitGTK!)
    for js in js_snapshot.values() {
        let (family, friendly_name, known_macros) = classify_controller(js.vid, js.pid, &js.name);
        let key = if js.vid != 0 || js.pid != 0 {
            (js.vid, js.pid)
        } else {
            (0xFFFE, js.js_index as u16)
        };
        grouped.insert(
            key,
            HidGamepadInfo {
                path_key: format!("{:04X}:{:04X}", js.vid, js.pid),
                product_name: friendly_name,
                manufacturer: "Linux Joystick".to_string(),
                vendor_id: format!("0x{:04X}", js.vid),
                product_id: format!("0x{:04X}", js.pid),
                family: family.to_string(),
                connection_hint: if js.is_bt {
                    "Bluetooth".to_string()
                } else {
                    "USB / Wireless Dongle".to_string()
                },
                usage_page: 0x01,
                usage: 0x05,
                known_macros,
                raw_report_hex: None,
                active_hid_signals: Vec::new(),
                is_linux_js: true,
                js_index: Some(js.js_index),
                timestamp_ms: js.timestamp_ms,
                buttons: js.buttons.clone(),
                axes: js.axes.clone(),
            },
        );
    }

    // 2. Merge companion HID macro interfaces when accessible
    if let Ok(api) = hidapi::HidApi::new() {
        for info in api.device_list() {
            let vid = info.vendor_id();
            let pid = info.product_id();
            let usage_page = info.usage_page();
            let usage = info.usage();
            let raw_product = info
                .product_string()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("HID Game Controller")
                .trim()
                .to_string();
            let pname_lower = raw_product.to_lowercase();

            if !is_controller_hid(vid, pid, usage_page, usage, &pname_lower) {
                continue;
            }

            let iface_key = format!("{:04X}:{:04X}:{:04X}:{:04X}", vid, pid, usage_page, usage);
            let live = live_snapshot.get(&iface_key);
            let path_str = info.path().to_string_lossy().to_string();
            let manufacturer = info
                .manufacturer_string()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("USB / Bluetooth")
                .trim()
                .to_string();
            let (family, friendly_name, known_macros) =
                classify_controller(vid, pid, &raw_product);
            let connection_hint = if path_str.to_lowercase().contains("bth")
                || path_str.to_lowercase().contains("{00001124")
            {
                "Bluetooth".to_string()
            } else {
                "USB / Wireless Dongle".to_string()
            };

            let entry = grouped.entry((vid, pid)).or_insert_with(|| HidGamepadInfo {
                path_key: format!("{:04X}:{:04X}", vid, pid),
                product_name: friendly_name,
                manufacturer,
                vendor_id: format!("0x{:04X}", vid),
                product_id: format!("0x{:04X}", pid),
                family: family.to_string(),
                connection_hint,
                usage_page,
                usage,
                known_macros,
                raw_report_hex: None,
                active_hid_signals: Vec::new(),
                is_linux_js: false,
                js_index: None,
                timestamp_ms: 0,
                buttons: Vec::new(),
                axes: Vec::new(),
            });

            if let Some(st) = live {
                if let Some(hex) = &st.raw_hex {
                    if usage_page >= 0xFF00 || entry.raw_report_hex.is_none() {
                        entry.raw_report_hex = Some(hex.clone());
                    }
                }
                for (sig, _) in &st.active_signals {
                    let tagged = if usage_page >= 0xFF00 {
                        format!("Macro {sig}")
                    } else if usage_page == 0x0C {
                        format!("Media {sig}")
                    } else {
                        sig.clone()
                    };
                    if !entry.active_hid_signals.contains(&tagged) {
                        entry.active_hid_signals.push(tagged);
                    }
                }
            }
        }
    }

    let mut out: Vec<HidGamepadInfo> = grouped.into_values().collect();
    out.sort_by(|a, b| a.product_name.cmp(&b.product_name));
    out
}

/// Triggers native Linux dual-motor force-feedback rumble (`EVIOCSFF` + `EV_FF`)
/// on the `/dev/input/event*` sibling of `/dev/input/js{js_index}` (zero-root via `uaccess`).
pub fn rumble_linux_gamepad(
    js_index: Option<u32>,
    duration_ms: u16,
    strong: f32,
    weak: f32,
) -> Result<(), String> {
    use std::io::Write;

    let target_indices: Vec<u32> = if let Some(idx) = js_index {
        vec![idx]
    } else if let Ok(map) = LIVE_JS_STATES.lock() {
        map.keys().copied().collect()
    } else {
        vec![0]
    };

    const EVIOCSFF: libc::c_ulong = 0x4030_4580;
    const EVIOCRMFF: libc::c_ulong = 0x4004_4581;
    const FF_RUMBLE: u16 = 0x50;
    const EV_FF: u16 = 0x15;

    let dur = duration_ms.clamp(40, 2500);
    let strong_mag = (strong.clamp(0.0, 1.0) * 65535.0).round() as u16;
    let weak_mag = (weak.clamp(0.0, 1.0) * 65535.0).round() as u16;

    let mut triggered = false;
    for idx in target_indices {
        let dev_dir = Path::new("/sys/class/input")
            .join(format!("js{idx}"))
            .join("device");
        let Ok(entries) = fs::read_dir(&dev_dir) else {
            continue;
        };
        let mut event_path: Option<String> = None;
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("event") && name[5..].chars().all(|c| c.is_ascii_digit()) {
                event_path = Some(format!("/dev/input/{name}"));
                break;
            }
        }
        let Some(ev_path) = event_path else {
            continue;
        };
        let Ok(mut file) = fs::OpenOptions::new().read(true).write(true).open(&ev_path) else {
            continue;
        };
        let fd = file.as_raw_fd();

        // Exact 48-byte Linux x86_64 `struct ff_effect` layout:
        // offset 0: type (u16), offset 2: id (i16 = -1), offset 4: direction (u16),
        // offset 10: replay.length (u16), offset 12: replay.delay (u16),
        // offset 16: u.rumble.strong_magnitude (u16), offset 18: u.rumble.weak_magnitude (u16)
        let mut effect = [0u8; 48];
        effect[0..2].copy_from_slice(&FF_RUMBLE.to_ne_bytes());
        effect[2..4].copy_from_slice(&(-1i16).to_ne_bytes());
        effect[10..12].copy_from_slice(&dur.to_ne_bytes());
        effect[16..18].copy_from_slice(&strong_mag.to_ne_bytes());
        effect[18..20].copy_from_slice(&weak_mag.to_ne_bytes());

        if unsafe { libc::ioctl(fd, EVIOCSFF as _, effect.as_mut_ptr()) } < 0 {
            continue;
        }
        let effect_id = i16::from_ne_bytes([effect[2], effect[3]]);

        let mut play_ev = [0u8; 24];
        play_ev[16..18].copy_from_slice(&EV_FF.to_ne_bytes());
        play_ev[18..20].copy_from_slice(&(effect_id as u16).to_ne_bytes());
        play_ev[20..24].copy_from_slice(&1i32.to_ne_bytes());
        if file.write_all(&play_ev).is_err() {
            unsafe {
                let _ = libc::ioctl(fd, EVIOCRMFF as _, effect_id as libc::c_int);
            }
            continue;
        }
        triggered = true;

        // Cleanly release the force-feedback slot after playback finishes
        let _ = std::thread::Builder::new()
            .name("spellbook-ff-cleanup".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(u64::from(dur) + 50));
                unsafe {
                    let _ = libc::ioctl(file.as_raw_fd(), EVIOCRMFF as _, effect_id as libc::c_int);
                }
            });
    }

    if triggered {
        Ok(())
    } else {
        Err("No rumble-capable Linux gamepad event device found".to_string())
    }
}
