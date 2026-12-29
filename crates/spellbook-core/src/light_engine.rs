//! Linux dynamic software keyboard lighting engine (`KeypressRipple`, `DualWave`,
//! `TempGradient`, `Heatmap`, `GpuMode`, `Battery`, `Aurora`, `Heartbeat`, `Ember`,
//! `CyberFlicker`, `TypingHeat`, `AmbientSync`, `AudioPulse`) + evdev key activity monitor.

use std::fs::{self, File};
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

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
static LATEST_AUDIO_PCT: AtomicU8 = AtomicU8::new(0);

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn set_software_fn_lock(enabled: bool) {
    FN_LOCK_ACTIVE.store(enabled, Ordering::Relaxed);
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

pub fn ensure_keypress_hook_started() {
    if HOOK_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }

    for dev_path in find_keyboard_evdevs() {
        let _ = std::thread::Builder::new()
            .name("spellbook-kbd-activity".into())
            .spawn(move || {
                let Ok(mut file) = File::open(&dev_path) else {
                    return;
                };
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
            // Smooth ambient drift fallback on Wayland (where direct screen grab requires portal)
            let phase = ((now % 9000) as f32 / 9000.0) * std::f32::consts::TAU;
            lerp_rgb(primary, secondary, 0.5 + 0.35 * phase.sin())
        }
        AuraMode::AudioPulse => {
            let phase = ((now % 1600) as f32 / 1600.0) * std::f32::consts::TAU;
            let level = (0.35 + 0.35 * phase.sin()).clamp(0.0, 1.0);
            LATEST_AUDIO_PCT.store((level * 100.0) as u8, Ordering::Relaxed);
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
