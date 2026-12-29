//! Linux dynamic software keyboard lighting engine (`KeypressRipple`, `DualWave`,
//! `TempGradient`, `Heatmap`, `GpuMode`, `Battery`, `Aurora`, `Heartbeat`, `Ember`,
//! `CyberFlicker`, `TypingHeat`, `AmbientSync`, `AudioPulse`) + live X11 Screen Sync,
//! live PipeWire Audio Pulse capture, and evdev/X11 key activity monitor.

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};
use std::fs::{self, File};
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::acpi::{AsusAcpi, GpuMode};
use crate::aura::{lerp_rgb, parse_hex_rgb, push_live_tuf_rgb, AuraMode};
use crate::config::AuraConfig;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKeyKind {
    NumLock,
    CapsLock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnLockAction {
    VolumeMute,
    KbLightDown,
    KbLightUp,
    CycleLightMode,
    CyclePerformance,
    Screenshot,
    BrightnessDown,
    BrightnessUp,
    ToggleTouchpad,
}

type LockKeyCallback = Arc<dyn Fn(LockKeyKind, bool) + Send + Sync + 'static>;
type FnLockCallback = Arc<dyn Fn(FnLockAction) + Send + Sync + 'static>;

static LAST_KEYPRESS_MS: AtomicU64 = AtomicU64::new(0);
static KEYPRESS_SEQ: AtomicU64 = AtomicU64::new(0);
static HOOK_STARTED: AtomicBool = AtomicBool::new(false);
static TYPING_HEAT_STATE: OnceLock<Mutex<(u64, f32)>> = OnceLock::new();
static FN_LOCK_ACTIVE: AtomicBool = AtomicBool::new(false);
static LOCK_KEY_CB: OnceLock<Mutex<Option<LockKeyCallback>>> = OnceLock::new();
static FN_ACTION_CB: OnceLock<Mutex<Option<FnLockCallback>>> = OnceLock::new();
static LAST_PUSHED_RGB: OnceLock<Mutex<Option<(u8, u8, u8)>>> = OnceLock::new();
static AMBIENT_SMOOTH_RGB: OnceLock<Mutex<Option<(u8, u8, u8)>>> = OnceLock::new();
static LATEST_AUDIO_PCT: AtomicU8 = AtomicU8::new(0);
static LAST_AUDIO_TICK_MS: AtomicU64 = AtomicU64::new(0);
static AUDIO_THREAD_RUNNING: AtomicBool = AtomicBool::new(false);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn reset_live_rgb_cache() {
    if let Some(cache) = LAST_PUSHED_RGB.get() {
        if let Ok(mut guard) = cache.lock() {
            *guard = None;
        }
    }
    if let Some(amb) = AMBIENT_SMOOTH_RGB.get() {
        if let Ok(mut guard) = amb.lock() {
            *guard = None;
        }
    }
}

pub fn set_software_fn_lock(enabled: bool) {
    FN_LOCK_ACTIVE.store(enabled, Ordering::Relaxed);
}

pub fn is_software_fn_lock_enabled() -> bool {
    FN_LOCK_ACTIVE.load(Ordering::Relaxed)
}

pub fn dispatch_fn_lock_action(action: FnLockAction) {
    if let Some(cb) = FN_ACTION_CB
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.clone())
    {
        cb(action);
    }
}

pub fn register_fn_lock_handler<F>(on_fn_action: F)
where
    F: Fn(FnLockAction) + Send + Sync + 'static,
{
    let slot = FN_ACTION_CB.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::new(on_fn_action));
    }
    ensure_keypress_hook_started();
}

pub fn start_keyboard_hook<F>(on_lock_key: F)
where
    F: Fn(LockKeyKind, bool) + Send + Sync + 'static,
{
    let slot = LOCK_KEY_CB.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(Arc::new(on_lock_key));
    }
    ensure_keypress_hook_started();
}

// =============================================================================
// Dynamic libX11.so.6 helper (Screen Sync + zero-root X11 Keypress/Lock watcher)
// =============================================================================

#[repr(C)]
struct XWindowAttributes {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    _pad: [u8; 256],
}

#[repr(C)]
struct XImageHeader {
    width: c_int,
    height: c_int,
    xoffset: c_int,
    format: c_int,
    data: *mut c_char,
    byte_order: c_int,
    bitmap_unit: c_int,
    bitmap_bit_order: c_int,
    bitmap_pad: c_int,
    depth: c_int,
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
}

type XErrorHandlerFn = extern "C" fn(*mut c_void, *mut c_void) -> c_int;

extern "C" fn ignore_x11_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    0
}

struct X11LightingApi {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
    get_window_attributes: unsafe extern "C" fn(*mut c_void, c_ulong, *mut XWindowAttributes) -> c_int,
    get_image: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_ulong,
        c_int,
    ) -> *mut XImageHeader,
    get_pixel: unsafe extern "C" fn(*mut XImageHeader, c_int, c_int) -> c_ulong,
    destroy_image: unsafe extern "C" fn(*mut XImageHeader) -> c_int,
    query_keymap: unsafe extern "C" fn(*mut c_void, *mut u8) -> c_int,
    xkb_get_indicator_state: Option<unsafe extern "C" fn(*mut c_void, c_uint, *mut c_uint) -> c_int>,
    set_error_handler: unsafe extern "C" fn(XErrorHandlerFn) -> *mut c_void,
}

unsafe impl Send for X11LightingApi {}
unsafe impl Sync for X11LightingApi {}

static X11_API: OnceLock<Option<X11LightingApi>> = OnceLock::new();

unsafe fn load_x11_sym<T>(lib: *mut c_void, name: &str) -> Option<T> {
    let c = CString::new(name).ok()?;
    let ptr = unsafe { libc::dlsym(lib, c.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

fn get_x11_api() -> Option<&'static X11LightingApi> {
    X11_API
        .get_or_init(|| {
            let lib_name = CString::new("libX11.so.6").ok()?;
            let lib = unsafe { libc::dlopen(lib_name.as_ptr(), libc::RTLD_LAZY) };
            if lib.is_null() {
                return None;
            }
            unsafe {
                Some(X11LightingApi {
                    open_display: load_x11_sym(lib, "XOpenDisplay")?,
                    default_root_window: load_x11_sym(lib, "XDefaultRootWindow")?,
                    get_window_attributes: load_x11_sym(lib, "XGetWindowAttributes")?,
                    get_image: load_x11_sym(lib, "XGetImage")?,
                    get_pixel: load_x11_sym(lib, "XGetPixel")?,
                    destroy_image: load_x11_sym(lib, "XDestroyImage")?,
                    query_keymap: load_x11_sym(lib, "XQueryKeymap")?,
                    xkb_get_indicator_state: load_x11_sym(lib, "XkbGetIndicatorState"),
                    set_error_handler: load_x11_sym(lib, "XSetErrorHandler")?,
                })
            }
        })
        .as_ref()
}

struct X11DisplayHandle(*mut c_void);
unsafe impl Send for X11DisplayHandle {}

static SCREEN_SYNC_DPY: OnceLock<Mutex<Option<X11DisplayHandle>>> = OnceLock::new();

#[inline]
fn extract_channel(pixel: c_ulong, mask: c_ulong) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let max_val = mask >> shift;
    let raw = (pixel & mask) >> shift;
    if max_val == 255 {
        raw as u8
    } else if max_val > 0 {
        ((raw * 255) / max_val).min(255) as u8
    } else {
        0
    }
}

/// Boosts saturation slightly so ambient desktop/video colors look vivid on keyboard LEDs.
fn boost_led_vibrancy((r, g, b): (u8, u8, u8)) -> (u8, u8, u8) {
    let rf = r as f32 / 255.0;
    let gf = g as f32 / 255.0;
    let bf = b as f32 / 255.0;
    let max_c = rf.max(gf).max(bf);
    let min_c = rf.min(gf).min(bf);
    if max_c < 0.04 {
        return (12, 16, 28);
    }
    let avg = (rf + gf + bf) / 3.0;
    let sat_boost = if (max_c - min_c) > 0.05 { 1.38 } else { 1.0 };
    let mut nr = (avg + (rf - avg) * sat_boost).clamp(0.0, 1.0);
    let mut ng = (avg + (gf - avg) * sat_boost).clamp(0.0, 1.0);
    let mut nb = (avg + (bf - avg) * sat_boost).clamp(0.0, 1.0);
    // Normalize dim scenes gently up toward LED visibility floor without blowing out dark frames
    let peak = nr.max(ng).max(nb);
    if peak > 0.06 && peak < 0.65 {
        let gain = (0.65 / peak).min(2.2);
        nr = (nr * gain).min(1.0);
        ng = (ng * gain).min(1.0);
        nb = (nb * gain).min(1.0);
    }
    (
        (nr * 255.0).round() as u8,
        (ng * 255.0).round() as u8,
        (nb * 255.0).round() as u8,
    )
}

/// Samples a fast 28x16 grid of the live X11 root display (~1-2 ms) and returns its
/// vibrant dominant RGB color for Screen Sync (`AmbientSync`).
fn sample_x11_screen_rgb() -> Option<(u8, u8, u8)> {
    if std::env::var_os("DISPLAY").is_none() {
        return None;
    }
    let x11 = get_x11_api()?;
    let dpy_lock = SCREEN_SYNC_DPY.get_or_init(|| Mutex::new(None));
    let mut guard = dpy_lock.lock().ok()?;
    if guard.is_none() {
        unsafe {
            (x11.set_error_handler)(ignore_x11_error);
        }
        let dpy = unsafe { (x11.open_display)(std::ptr::null()) };
        if dpy.is_null() {
            return None;
        }
        *guard = Some(X11DisplayHandle(dpy));
    }
    let dpy = guard.as_ref()?.0;
    let root = unsafe { (x11.default_root_window)(dpy) };

    let mut attrs: XWindowAttributes = unsafe { std::mem::zeroed() };
    if unsafe { (x11.get_window_attributes)(dpy, root, &mut attrs) } == 0 {
        return None;
    }
    let w = attrs.width;
    let h = attrs.height;
    if w < 64 || h < 64 {
        return None;
    }

    // Grab central 88% of screen (avoids top panel / taskbar dominating the color)
    let x0 = (w as f32 * 0.06) as c_int;
    let y0 = (h as f32 * 0.06) as c_int;
    let sw = ((w as f32 * 0.88) as c_uint).max(16);
    let sh = ((h as f32 * 0.88) as c_uint).max(16);

    const ALL_PLANES: c_ulong = 0xFFFF_FFFF;
    const Z_PIXMAP: c_int = 2;
    let img = unsafe { (x11.get_image)(dpy, root, x0, y0, sw, sh, ALL_PLANES, Z_PIXMAP) };
    if img.is_null() {
        return None;
    }

    let (rm, gm, bm) = unsafe {
        let r = (*img).red_mask;
        let g = (*img).green_mask;
        let b = (*img).blue_mask;
        if r != 0 && g != 0 && b != 0 {
            (r, g, b)
        } else {
            (0x00FF_0000, 0x0000_FF00, 0x0000_00FF)
        }
    };

    const COLS: usize = 28;
    const ROWS: usize = 16;
    let mut samples = Vec::with_capacity(COLS * ROWS);
    let step_x = (sw as usize / COLS).max(1);
    let step_y = (sh as usize / ROWS).max(1);

    for row in 0..ROWS {
        let py = ((row * step_y) + step_y / 2).min(sh as usize - 1) as c_int;
        for col in 0..COLS {
            let px = ((col * step_x) + step_x / 2).min(sw as usize - 1) as c_int;
            let pixel = unsafe { (x11.get_pixel)(img, px, py) };
            samples.push((
                extract_channel(pixel, rm),
                extract_channel(pixel, gm),
                extract_channel(pixel, bm),
            ));
        }
    }

    unsafe {
        (x11.destroy_image)(img);
    }

    let dom = compute_vibrant_dominant_rgb(&samples);
    Some(boost_led_vibrancy(dom))
}

// =============================================================================
// On-demand PipeWire / PulseAudio monitor peak capture for Audio Pulse
// =============================================================================

fn ensure_audio_capture_running() {
    LAST_AUDIO_TICK_MS.store(now_ms(), Ordering::Relaxed);
    if AUDIO_THREAD_RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }

    let _ = std::thread::Builder::new()
        .name("spellbook-audio-pulse".into())
        .spawn(|| {
            let child_res = Command::new("pw-cat")
                .args([
                    "--record",
                    "--raw",
                    "--rate",
                    "16000",
                    "--channels",
                    "1",
                    "--format",
                    "s16",
                    "--latency",
                    "40ms",
                    "-P",
                    "{ stream.capture.sink = true }",
                    "-",
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .or_else(|_| {
                    Command::new("pw-record")
                        .args([
                            "--rate",
                            "16000",
                            "--channels",
                            "1",
                            "--format",
                            "s16",
                            "--latency",
                            "40ms",
                            "-P",
                            "{ stream.capture.sink = true }",
                            "-",
                        ])
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                })
                .or_else(|_| {
                    Command::new("parec")
                        .args(["--format=s16le", "--channels=1", "--rate=16000"])
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null())
                        .spawn()
                });

            let Ok(mut child) = child_res else {
                AUDIO_THREAD_RUNNING.store(false, Ordering::SeqCst);
                return;
            };

            if let Some(mut stdout) = child.stdout.take() {
                let mut buf = [0u8; 1024];
                let mut smooth = 0.0f32;
                let mut first_chunk = true;
                while let Ok(n) = stdout.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if now_ms().saturating_sub(LAST_AUDIO_TICK_MS.load(Ordering::Relaxed)) > 3000 {
                        break;
                    }
                    let start = if first_chunk && n >= 44 && &buf[0..4] == b"RIFF" {
                        44
                    } else {
                        0
                    };
                    first_chunk = false;

                    let mut sum_sq = 0.0f64;
                    let mut count = 0usize;
                    let mut i = start;
                    while i + 1 < n {
                        let sample = i16::from_le_bytes([buf[i], buf[i + 1]]) as f64 / 32768.0;
                        sum_sq += sample * sample;
                        count += 1;
                        i += 2;
                    }
                    if count > 0 {
                        let rms = (sum_sq / count as f64).sqrt() as f32;
                        // Map typical music/game RMS (0.01..0.32) smoothly to 0..100
                        let level = ((rms * 3.4).powf(0.75) * 100.0).clamp(0.0, 100.0);
                        smooth = if level > smooth {
                            smooth * 0.35 + level * 0.65
                        } else {
                            smooth * 0.72 + level * 0.28
                        };
                        LATEST_AUDIO_PCT.store(smooth.round() as u8, Ordering::Relaxed);
                    }
                }
            }

            let _ = child.kill();
            let _ = child.wait();
            LATEST_AUDIO_PCT.store(0, Ordering::Relaxed);
            AUDIO_THREAD_RUNNING.store(false, Ordering::SeqCst);
        });
}

// =============================================================================
// Keyboard activity & CapsLock/NumLock monitor (evdev + zero-root X11 fallback)
// =============================================================================

fn find_keyboard_evdevs() -> Vec<String> {
    let mut devs = Vec::new();
    let Ok(content) = fs::read_to_string("/proc/bus/input/devices") else {
        return devs;
    };
    for section in content.split("\n\n") {
        let lower = section.to_ascii_lowercase();
        if !lower.contains("keyboard") && !lower.contains("at translated set 2") {
            continue;
        }
        for line in section.lines() {
            if let Some(h) = line.strip_prefix("H: Handlers=") {
                if h.contains("kbd") {
                    for tok in h.split_whitespace() {
                        if tok.starts_with("event") {
                            let path = format!("/dev/input/{tok}");
                            if !devs.contains(&path) {
                                devs.push(path);
                            }
                        }
                    }
                }
            }
        }
    }
    devs
}

fn spawn_x11_keyboard_monitor() {
    if std::env::var_os("DISPLAY").is_none() {
        return;
    }
    let Some(x11) = get_x11_api() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("spellbook-x11-kbd-activity".into())
        .spawn(move || {
            unsafe {
                (x11.set_error_handler)(ignore_x11_error);
            }
            let dpy = unsafe { (x11.open_display)(std::ptr::null()) };
            if dpy.is_null() {
                return;
            }
            let mut prev_keys = [0u8; 32];
            let mut cur_keys = [0u8; 32];
            unsafe {
                (x11.query_keymap)(dpy, prev_keys.as_mut_ptr());
            }

            let mut prev_ind: Option<c_uint> = None;
            const XKB_USE_CORE_KBD: c_uint = 0x0100;

            loop {
                std::thread::sleep(Duration::from_millis(30));
                unsafe {
                    (x11.query_keymap)(dpy, cur_keys.as_mut_ptr());
                }
                let mut newly_pressed = 0u64;
                for i in 0..32 {
                    let diff = cur_keys[i] & !prev_keys[i];
                    if diff != 0 {
                        newly_pressed += diff.count_ones() as u64;
                    }
                }
                prev_keys = cur_keys;

                if newly_pressed > 0 {
                    LAST_KEYPRESS_MS.store(now_ms(), Ordering::Relaxed);
                    KEYPRESS_SEQ.fetch_add(newly_pressed, Ordering::Relaxed);
                }

                if let Some(get_ind) = x11.xkb_get_indicator_state {
                    let mut state: c_uint = 0;
                    if unsafe { get_ind(dpy, XKB_USE_CORE_KBD, &mut state) } != 0 {
                        if let Some(prev) = prev_ind {
                            let changed = prev ^ state;
                            if (changed & 0x01) != 0 {
                                if let Some(cb) = LOCK_KEY_CB
                                    .get()
                                    .and_then(|m| m.lock().ok())
                                    .and_then(|g| g.clone())
                                {
                                    cb(LockKeyKind::CapsLock, (state & 0x01) != 0);
                                }
                            }
                            if (changed & 0x02) != 0 {
                                if let Some(cb) = LOCK_KEY_CB
                                    .get()
                                    .and_then(|m| m.lock().ok())
                                    .and_then(|g| g.clone())
                                {
                                    cb(LockKeyKind::NumLock, (state & 0x02) != 0);
                                }
                            }
                        }
                        prev_ind = Some(state);
                    }
                }
            }
        });
}

pub fn ensure_keypress_hook_started() {
    if HOOK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    let mut opened_any_evdev = false;
    let mut failed_any_evdev = false;
    for dev_path in find_keyboard_evdevs() {
        let Ok(mut file) = File::open(&dev_path) else {
            failed_any_evdev = true;
            continue;
        };
        opened_any_evdev = true;
        let _ = std::thread::Builder::new()
            .name("spellbook-kbd-activity".into())
            .spawn(move || {
                let mut buf = [0u8; 24];
                let mut caps_on = false;
                let mut num_on = true;
                while file.read_exact(&mut buf).is_ok() {
                    let ev_type = u16::from_ne_bytes([buf[16], buf[17]]);
                    let ev_code = u16::from_ne_bytes([buf[18], buf[19]]);
                    let ev_val = i32::from_ne_bytes([buf[20], buf[21], buf[22], buf[23]]);

                    if ev_type == 1 && ev_val == 1 {
                        LAST_KEYPRESS_MS.store(now_ms(), Ordering::Relaxed);
                        KEYPRESS_SEQ.fetch_add(1, Ordering::Relaxed);

                        // KEY_CAPSLOCK = 58, KEY_NUMLOCK = 69
                        if ev_code == 58 || ev_code == 69 {
                            let (kind, next_state) = if ev_code == 58 {
                                caps_on = !caps_on;
                                (LockKeyKind::CapsLock, caps_on)
                            } else {
                                num_on = !num_on;
                                (LockKeyKind::NumLock, num_on)
                            };
                            if let Some(cb) = LOCK_KEY_CB
                                .get()
                                .and_then(|m| m.lock().ok())
                                .and_then(|g| g.clone())
                            {
                                cb(kind, next_state);
                            }
                        }
                    }
                }
            });
    }

    // If non-root user is not in `input` group (so `/dev/input/event3` failed to open),
    // use zero-root X11 keymap & XKB indicator polling so KeypressRipple, TypingHeat & Lock OSD work!
    if !opened_any_evdev || failed_any_evdev {
        spawn_x11_keyboard_monitor();
    }
}

pub fn last_keypress_timestamp_ms() -> u64 {
    LAST_KEYPRESS_MS.load(Ordering::Relaxed)
}

pub fn latest_live_rgb_hex() -> Option<String> {
    LAST_PUSHED_RGB
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| *g)
        .map(|(r, g, b)| format!("#{r:02X}{g:02X}{b:02X}"))
}

pub fn latest_audio_peak_pct() -> u8 {
    LATEST_AUDIO_PCT.load(Ordering::Relaxed)
}

pub fn gpu_mode_rgb(mode: GpuMode) -> (u8, u8, u8) {
    match mode {
        GpuMode::Eco => (46, 230, 140),
        GpuMode::Standard => (72, 180, 255),
        GpuMode::Optimized => (176, 128, 255),
        GpuMode::Ultimate => (255, 56, 86),
    }
}

pub fn battery_percent_rgb(pct: u8) -> (u8, u8, u8) {
    let p = pct.min(100) as f32 / 100.0;
    if p <= 0.5 {
        lerp_rgb((255, 42, 68), (255, 190, 48), p * 2.0)
    } else {
        lerp_rgb((255, 190, 48), (46, 230, 140), (p - 0.5) * 2.0)
    }
}

pub fn compute_vibrant_dominant_rgb(rgb_pixels: &[(u8, u8, u8)]) -> (u8, u8, u8) {
    if rgb_pixels.is_empty() {
        return (122, 174, 255);
    }
    let mut r_sum = 0.0f32;
    let mut g_sum = 0.0f32;
    let mut b_sum = 0.0f32;
    let mut w_sum = 0.0f32;
    for &(r, g, b) in rgb_pixels {
        let max_c = r.max(g).max(b) as f32;
        let min_c = r.min(g).min(b) as f32;
        let sat = if max_c > 0.0 {
            (max_c - min_c) / max_c
        } else {
            0.0
        };
        let weight = 0.15 + sat * sat * (max_c / 255.0);
        r_sum += r as f32 * weight;
        g_sum += g as f32 * weight;
        b_sum += b as f32 * weight;
        w_sum += weight;
    }
    if w_sum <= 0.0 {
        return (122, 174, 255);
    }
    (
        (r_sum / w_sum).round().clamp(0.0, 255.0) as u8,
        (g_sum / w_sum).round().clamp(0.0, 255.0) as u8,
        (b_sum / w_sum).round().clamp(0.0, 255.0) as u8,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn tick_dynamic_light(
    acpi: &AsusAcpi,
    light: &AuraConfig,
    cpu_temp_c: Option<f32>,
    gpu_temp_c: Option<f32>,
    gpu_mode: GpuMode,
    battery_pct: Option<u8>,
) -> Option<(u8, u8, u8)> {
    if light.brightness == 0 || light.accent_sync || !light.mode.is_software_driven() {
        return None;
    }

    let primary = parse_hex_rgb(&light.color1_hex);
    let secondary = parse_hex_rgb(&light.color2_hex);
    let now = now_ms();

    let rgb = match light.mode {
        AuraMode::KeypressRipple => {
            ensure_keypress_hook_started();
            let last = LAST_KEYPRESS_MS.load(Ordering::Relaxed);
            let elapsed = now.saturating_sub(last) as f32;
            let decay = light.speed.decay_duration_ms();
            let intensity = if last == 0 || elapsed >= decay {
                0.0
            } else {
                let rem = 1.0 - (elapsed / decay);
                rem * rem
            };
            lerp_rgb(primary, secondary, intensity)
        }
        AuraMode::DualWave => {
            let period_ms = match light.speed {
                crate::aura::AuraSpeed::Slow => 5000.0,
                crate::aura::AuraSpeed::Normal => 2800.0,
                crate::aura::AuraSpeed::Fast => 1400.0,
            };
            let phase = ((now % period_ms as u64) as f32 / period_ms) * std::f32::consts::TAU;
            let t = 0.5 + 0.5 * phase.sin();
            lerp_rgb(primary, secondary, t)
        }
        AuraMode::TempGradient | AuraMode::Heatmap => {
            let peak = cpu_temp_c.unwrap_or(45.0).max(gpu_temp_c.unwrap_or(0.0));
            let t = ((peak - 40.0) / 48.0).clamp(0.0, 1.0);
            if light.mode == AuraMode::Heatmap {
                if t <= 0.5 {
                    lerp_rgb((0, 229, 255), (255, 184, 48), t * 2.0)
                } else {
                    lerp_rgb((255, 184, 48), (255, 42, 68), (t - 0.5) * 2.0)
                }
            } else {
                lerp_rgb(primary, secondary, t)
            }
        }
        AuraMode::GpuMode => gpu_mode_rgb(gpu_mode),
        AuraMode::Battery => battery_percent_rgb(battery_pct.unwrap_or(80)),
        AuraMode::AmbientSync => {
            if let Some(target) = sample_x11_screen_rgb() {
                let alpha = match light.speed {
                    crate::aura::AuraSpeed::Slow => 0.22,
                    crate::aura::AuraSpeed::Normal => 0.42,
                    crate::aura::AuraSpeed::Fast => 0.72,
                };
                let smooth_slot = AMBIENT_SMOOTH_RGB.get_or_init(|| Mutex::new(None));
                if let Ok(mut prev) = smooth_slot.lock() {
                    let next = match *prev {
                        Some(p) => lerp_rgb(p, target, alpha),
                        None => target,
                    };
                    *prev = Some(next);
                    next
                } else {
                    target
                }
            } else {
                // Graceful Wayland-only fallback when DISPLAY/X11 root capture isn't available
                let phase = ((now % 9000) as f32 / 9000.0) * std::f32::consts::TAU;
                lerp_rgb(primary, secondary, 0.5 + 0.35 * phase.sin())
            }
        }
        AuraMode::AudioPulse => {
            ensure_audio_capture_running();
            let pct = LATEST_AUDIO_PCT.load(Ordering::Relaxed);
            let level = (pct as f32 / 100.0).clamp(0.0, 1.0);
            lerp_rgb(primary, secondary, level)
        }
        AuraMode::Aurora => {
            let speed_scale = match light.speed {
                crate::aura::AuraSpeed::Slow => 0.45,
                crate::aura::AuraSpeed::Normal => 0.85,
                crate::aura::AuraSpeed::Fast => 1.55,
            };
            let t_sec = (now as f32 / 1000.0) * speed_scale;
            let wave_a = 0.5 + 0.5 * (t_sec * 0.9).sin();
            let wave_b = 0.5 + 0.5 * (t_sec * 1.47 + 1.3).sin();
            let shimmer = (0.5 + 0.5 * (t_sec * 2.3 + 2.4).cos()) * 0.28;
            let mid = lerp_rgb(primary, secondary, (wave_a * 0.65 + wave_b * 0.35).clamp(0.0, 1.0));
            lerp_rgb(mid, (122, 235, 224), shimmer)
        }
        AuraMode::Heartbeat => {
            let period_ms = match light.speed {
                crate::aura::AuraSpeed::Slow => 1850.0,
                crate::aura::AuraSpeed::Normal => 1250.0,
                crate::aura::AuraSpeed::Fast => 820.0,
            };
            let p = ((now % period_ms as u64) as f32) / period_ms;
            let lub = (-((p - 0.14) / 0.055).powi(2)).exp();
            let dub = (-((p - 0.30) / 0.065).powi(2)).exp() * 0.82;
            lerp_rgb(primary, secondary, (lub + dub).clamp(0.0, 1.0))
        }
        AuraMode::Ember => {
            let speed_scale = match light.speed {
                crate::aura::AuraSpeed::Slow => 0.55,
                crate::aura::AuraSpeed::Normal => 1.0,
                crate::aura::AuraSpeed::Fast => 1.75,
            };
            let s = (now as f32 / 1000.0) * speed_scale;
            let f1 = (s * 2.7).sin();
            let f2 = (s * 6.3 + 0.9).sin() * 0.55;
            let f3 = (s * 11.1 + 2.1).cos() * 0.30;
            let flicker = (0.48 + 0.32 * (f1 + f2 + f3) / 1.85).clamp(0.0, 1.0);
            lerp_rgb(primary, secondary, flicker)
        }
        AuraMode::CyberFlicker => {
            let period = match light.speed {
                crate::aura::AuraSpeed::Slow => 190u64,
                crate::aura::AuraSpeed::Normal => 115u64,
                crate::aura::AuraSpeed::Fast => 68u64,
            };
            let step = now / period;
            let h = step
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407)
                >> 48;
            let level = if h % 19 == 0 {
                1.0
            } else if h % 11 == 0 {
                0.68
            } else if h % 7 == 0 {
                0.24
            } else {
                0.0
            };
            lerp_rgb(primary, secondary, level)
        }
        AuraMode::TypingHeat => {
            ensure_keypress_hook_started();
            let seq = KEYPRESS_SEQ.load(Ordering::Relaxed);
            let st = TYPING_HEAT_STATE.get_or_init(|| Mutex::new((seq, 0.0)));
            let heat = if let Ok(mut g) = st.lock() {
                let delta = seq.saturating_sub(g.0);
                g.0 = seq;
                g.1 = (g.1 * 0.92 + (delta as f32) * 0.14).clamp(0.0, 1.0);
                g.1
            } else {
                0.0
            };
            lerp_rgb(primary, secondary, heat)
        }
        _ => primary,
    };

    let cache = LAST_PUSHED_RGB.get_or_init(|| Mutex::new(None));
    let should_push = if let Ok(mut prev) = cache.lock() {
        let diff = match *prev {
            Some((pr, pg, pb)) => {
                (pr as i16 - rgb.0 as i16).abs()
                    + (pg as i16 - rgb.1 as i16).abs()
                    + (pb as i16 - rgb.2 as i16).abs()
            }
            None => 999,
        };
        if diff >= 4 {
            *prev = Some(rgb);
            true
        } else {
            false
        }
    } else {
        true
    };

    if should_push {
        push_live_tuf_rgb(acpi, rgb);
    }
    Some(rgb)
}
