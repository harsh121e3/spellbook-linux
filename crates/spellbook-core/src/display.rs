//! Linux display refresh-rate inspection and switching across Wayland & X11:
//! `cosmic-randr` (Pop!_OS COSMIC), `wlr-randr` (wlroots/Wayland), `kscreen-doctor` (KDE),
//! `xrandr` (X11/XWayland), and `/sys/class/drm` fallback.

use std::collections::BTreeSet;
use std::fs;
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::linux_sysfs;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub width: u32,
    pub height: u32,
    pub current_hz: u32,
    pub available_hz: Vec<u32>,
}

fn run_out(prog: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(prog)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Parses `cosmic-randr list` output (Pop!_OS COSMIC Wayland).
fn query_cosmic_randr() -> Option<(String, DisplayInfo)> {
    let raw = run_out("cosmic-randr", &["list"])?;
    let mut current_output: Option<String> = None;
    let mut chosen_output: Option<String> = None;
    let mut best_info: Option<DisplayInfo> = None;

    let mut cur_w = 0u32;
    let mut cur_h = 0u32;
    let mut cur_hz = 0u32;
    let mut modes: Vec<(u32, u32, u32, bool)> = Vec::new();

    let flush = |out_name: &Option<String>,
                 modes: &[(u32, u32, u32, bool)],
                 cw: u32,
                 ch: u32,
                 chz: u32,
                 chosen: &mut Option<String>,
                 best: &mut Option<DisplayInfo>| {
        let Some(name) = out_name else { return };
        if cw == 0 || ch == 0 {
            return;
        }
        let is_edp = name.to_ascii_lowercase().starts_with("edp");
        if chosen.is_some() && !is_edp {
            return;
        }
        let mut hz_set = BTreeSet::new();
        for &(w, h, hz, _) in modes {
            if w == cw && h == ch && hz >= 40 {
                hz_set.insert(hz);
            }
        }
        if chz > 0 {
            hz_set.insert(chz);
        }
        *chosen = Some(name.clone());
        *best = Some(DisplayInfo {
            width: cw,
            height: ch,
            current_hz: if chz > 0 { chz } else { *hz_set.iter().next_back().unwrap_or(&60) },
            available_hz: hz_set.into_iter().collect(),
        });
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if !line.starts_with(' ') && !line.starts_with('\t') && !trimmed.is_empty() {
            flush(
                &current_output,
                &modes,
                cur_w,
                cur_h,
                cur_hz,
                &mut chosen_output,
                &mut best_info,
            );
            current_output = trimmed.split_whitespace().next().map(String::from);
            modes.clear();
            cur_w = 0;
            cur_h = 0;
            cur_hz = 0;
            continue;
        }
        // Mode lines look like: "1920x1200 @ 144.000 Hz (current) (preferred)"
        if trimmed.contains('@') && trimmed.contains("Hz") {
            let is_current = trimmed.contains("(current)") || trimmed.contains('*');
            if let Some((res_part, rest)) = trimmed.split_once('@') {
                let res = res_part.trim();
                if let Some((ws, hs)) = res.split_once('x') {
                    if let (Ok(w), Ok(h)) = (ws.trim().parse::<u32>(), hs.trim().parse::<u32>()) {
                        let hz_str = rest
                            .split("Hz")
                            .next()
                            .unwrap_or("")
                            .trim()
                            .split_whitespace()
                            .next()
                            .unwrap_or("");
                        if let Ok(hz_f) = hz_str.parse::<f64>() {
                            let hz = hz_f.round() as u32;
                            modes.push((w, h, hz, is_current));
                            if is_current {
                                cur_w = w;
                                cur_h = h;
                                cur_hz = hz;
                            }
                        }
                    }
                }
            }
        }
    }
    flush(
        &current_output,
        &modes,
        cur_w,
        cur_h,
        cur_hz,
        &mut chosen_output,
        &mut best_info,
    );

    Some((chosen_output?, best_info?))
}

fn find_wlr_randr() -> Option<String> {
    linux_sysfs::find_executable("wlr-randr").map(|p| p.to_string_lossy().to_string())
}

fn query_wlr_randr() -> Option<(String, DisplayInfo, Vec<(u32, u32, f64)>)> {
    let bin = find_wlr_randr()?;
    let raw = run_out(&bin, &["--json"])?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let arr = val.as_array()?;
    let output = arr
        .iter()
        .find(|o| {
            o.get("name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_ascii_lowercase().starts_with("edp"))
                .unwrap_or(false)
        })
        .or_else(|| {
            arr.iter()
                .find(|o| o.get("enabled").and_then(|e| e.as_bool()).unwrap_or(false))
        })?;

    let name = output.get("name")?.as_str()?.to_string();
    let modes = output.get("modes")?.as_array()?;
    let cur = modes
        .iter()
        .find(|m| m.get("current").and_then(|c| c.as_bool()).unwrap_or(false))
        .or_else(|| modes.first())?;

    let cw = cur.get("width")?.as_u64()? as u32;
    let ch = cur.get("height")?.as_u64()? as u32;
    let chz = cur.get("refresh")?.as_f64()?.round() as u32;

    let mut hz_set = BTreeSet::new();
    let mut exact = Vec::new();
    for m in modes {
        let w = m.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let h = m.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let r = m.get("refresh").and_then(|v| v.as_f64()).unwrap_or(0.0);
        if w == cw && h == ch && r >= 40.0 {
            hz_set.insert(r.round() as u32);
            exact.push((w, h, r));
        }
    }
    if chz > 0 {
        hz_set.insert(chz);
    }

    Some((
        name,
        DisplayInfo {
            width: cw,
            height: ch,
            current_hz: chz,
            available_hz: hz_set.into_iter().collect(),
        },
        exact,
    ))
}

fn query_xrandr() -> Option<(String, DisplayInfo)> {
    let raw = run_out("xrandr", &["--query"])?;
    let mut cur_out: Option<String> = None;
    let mut chosen: Option<String> = None;
    let mut chosen_info: Option<DisplayInfo> = None;
    let mut cur_res: Option<(u32, u32)> = None;
    let mut cur_hz = 0u32;
    let mut rates = BTreeSet::new();

    for line in raw.lines() {
        if line.contains(" connected") {
            if let (Some(name), Some((w, h))) = (&cur_out, cur_res) {
                let is_edp = name.to_ascii_lowercase().starts_with("edp");
                if chosen.is_none() || is_edp {
                    if cur_hz > 0 {
                        rates.insert(cur_hz);
                    }
                    chosen = Some(name.clone());
                    chosen_info = Some(DisplayInfo {
                        width: w,
                        height: h,
                        current_hz: cur_hz,
                        available_hz: rates.iter().copied().collect(),
                    });
                }
            }
            cur_out = line.split_whitespace().next().map(String::from);
            cur_res = None;
            cur_hz = 0;
            rates.clear();
            continue;
        }
        if cur_out.is_some() && line.starts_with("   ") {
            let mut toks = line.split_whitespace();
            let Some(res) = toks.next() else { continue };
            let Some((ws, hs)) = res.split_once('x') else { continue };
            let (Ok(w), Ok(h)) = (ws.parse::<u32>(), hs.parse::<u32>()) else { continue };
            let rate_toks: Vec<&str> = toks.collect();
            let is_cur_line = rate_toks.iter().any(|t| t.contains('*'));
            if is_cur_line {
                cur_res = Some((w, h));
                rates.clear();
            }
            if cur_res == Some((w, h)) {
                for tok in rate_toks {
                    let has_star = tok.contains('*');
                    let clean = tok.trim_end_matches(|c| c == '*' || c == '+');
                    if let Ok(r) = clean.parse::<f64>() {
                        let hz = r.round() as u32;
                        if hz >= 40 {
                            rates.insert(hz);
                            if has_star {
                                cur_hz = hz;
                            }
                        }
                    }
                }
            }
        }
    }
    if let (Some(name), Some((w, h))) = (&cur_out, cur_res) {
        let is_edp = name.to_ascii_lowercase().starts_with("edp");
        if chosen.is_none() || is_edp {
            if cur_hz > 0 {
                rates.insert(cur_hz);
            }
            chosen = Some(name.clone());
            chosen_info = Some(DisplayInfo {
                width: w,
                height: h,
                current_hz: cur_hz,
                available_hz: rates.into_iter().collect(),
            });
        }
    }
    Some((chosen?, chosen_info?))
}

fn query_drm_sysfs_fallback() -> Option<DisplayInfo> {
    let entries = fs::read_dir("/sys/class/drm").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.contains("eDP") {
            continue;
        }
        let status = linux_sysfs::read_attr(entry.path().join("status")).unwrap_or_default();
        if status != "connected" {
            continue;
        }
        if let Some(modes) = linux_sysfs::read_attr(entry.path().join("modes")) {
            if let Some(first) = modes.lines().next() {
                let res = first.split('p').next().unwrap_or(first);
                if let Some((ws, hs)) = res.split_once('x') {
                    if let (Ok(w), Ok(h)) = (ws.parse::<u32>(), hs.parse::<u32>()) {
                        return Some(DisplayInfo {
                            width: w,
                            height: h,
                            current_hz: 144,
                            available_hz: vec![60, 144],
                        });
                    }
                }
            }
        }
    }
    None
}

pub fn query_primary_display() -> DisplayInfo {
    if let Some((_, info)) = query_cosmic_randr() {
        return info;
    }
    if let Some((_, info, _)) = query_wlr_randr() {
        return info;
    }
    if let Some((_, info)) = query_xrandr() {
        return info;
    }
    if let Some(info) = query_drm_sysfs_fallback() {
        return info;
    }
    DisplayInfo {
        width: 1920,
        height: 1200,
        current_hz: 60,
        available_hz: vec![60],
    }
}

pub fn set_primary_refresh_rate(hz: u32) -> Result<(), String> {
    // 1. COSMIC Wayland (`cosmic-randr mode <output> <width> <height> --refresh <hz>`)
    if let Some((output, info)) = query_cosmic_randr() {
        if info.current_hz == hz {
            return Ok(());
        }
        let status = Command::new("cosmic-randr")
            .args([
                "mode",
                &output,
                &info.width.to_string(),
                &info.height.to_string(),
                "--refresh",
                &hz.to_string(),
            ])
            .stdin(Stdio::null())
            .status()
            .map_err(|e| format!("cosmic-randr failed: {e}"))?;
        if status.success() {
            return Ok(());
        }
    }

    // 2. wlr-randr (Wayland wlroots / COSMIC / Hyprland / Sway / KDE 6.6+)
    if let Some((output, info, exact)) = query_wlr_randr() {
        if info.current_hz == hz {
            return Ok(());
        }
        let best_rate = exact
            .iter()
            .min_by(|a, b| {
                (a.2 - hz as f64)
                    .abs()
                    .partial_cmp(&(b.2 - hz as f64).abs())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|m| m.2)
            .unwrap_or(hz as f64);
        let mode_str = format!("{}x{}@{best_rate:.3}Hz", info.width, info.height);
        if let Some(bin) = find_wlr_randr() {
            let status = Command::new(bin)
                .args(["--output", &output, "--mode", &mode_str])
                .stdin(Stdio::null())
                .status()
                .map_err(|e| format!("wlr-randr failed: {e}"))?;
            if status.success() {
                return Ok(());
            }
        }
    }

    // 3. X11 / XWayland xrandr
    if let Some((output, info)) = query_xrandr() {
        if info.current_hz == hz {
            return Ok(());
        }
        let res = format!("{}x{}", info.width, info.height);
        let status = Command::new("xrandr")
            .args(["--output", &output, "--mode", &res, "--rate", &hz.to_string()])
            .stdin(Stdio::null())
            .status()
            .map_err(|e| format!("xrandr failed: {e}"))?;
        if status.success() {
            return Ok(());
        }
    }

    Err(format!(
        "Could not set refresh rate to {hz} Hz via cosmic-randr, wlr-randr, or xrandr"
    ))
}
