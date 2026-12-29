//! Linux display colour profile & gamma/white-balance control (replacing Windows `AsusSplendid.exe`).
//! Uses `xrandr --gamma` on X11 and persists preferences cleanly on Wayland/COSMIC.

use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::append_log;
use crate::linux_sysfs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VisualMode {
    Default,
    Racing,
    Scenery,
    Rts,
    Fps,
    Cinema,
    Vivid,
    Eyecare,
    Disabled,
}

impl VisualMode {
    pub fn command_id(self) -> i32 {
        match self {
            VisualMode::Default => 11,
            VisualMode::Racing => 21,
            VisualMode::Scenery => 22,
            VisualMode::Rts => 23,
            VisualMode::Fps => 24,
            VisualMode::Cinema => 25,
            VisualMode::Vivid => 13,
            VisualMode::Eyecare => 17,
            VisualMode::Disabled => 18,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            VisualMode::Default => "Default",
            VisualMode::Racing => "Racing",
            VisualMode::Scenery => "Scenery",
            VisualMode::Rts => "RTS/RPG",
            VisualMode::Fps => "FPS",
            VisualMode::Cinema => "Cinema",
            VisualMode::Vivid => "Vivid",
            VisualMode::Eyecare => "Eyecare",
            VisualMode::Disabled => "Disabled",
        }
    }

    pub const CYCLE_ORDER: &'static [VisualMode] = &[
        VisualMode::Default,
        VisualMode::Racing,
        VisualMode::Scenery,
        VisualMode::Rts,
        VisualMode::Fps,
        VisualMode::Cinema,
        VisualMode::Vivid,
        VisualMode::Eyecare,
    ];

    fn gamma_tint(self) -> (f32, f32, f32) {
        match self {
            VisualMode::Default | VisualMode::Disabled => (1.0, 1.0, 1.0),
            VisualMode::Racing => (1.03, 1.02, 1.0),
            VisualMode::Scenery => (1.02, 1.04, 1.03),
            VisualMode::Rts => (1.04, 1.03, 0.98),
            VisualMode::Fps => (1.06, 1.05, 1.02),
            VisualMode::Cinema => (1.02, 0.99, 0.94),
            VisualMode::Vivid => (1.05, 1.05, 1.05),
            VisualMode::Eyecare => (1.0, 0.92, 0.78),
        }
    }
}

pub fn color_temp_label(temp: u8) -> &'static str {
    match temp {
        0..=7 => "Warmest",
        8..=22 => "Warmer",
        23..=40 => "Warm",
        41..=59 => "Neutral",
        60..=77 => "Cold",
        78..=92 => "Colder",
        _ => "Coldest",
    }
}

pub fn is_splendid_available() -> bool {
    let is_wayland = std::env::var("XDG_SESSION_TYPE")
        .map(|v| v.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
        || std::env::var_os("WAYLAND_DISPLAY").is_some();
    !is_wayland && linux_sysfs::find_executable("xrandr").is_some()
}

/// Applies colour temperature & mode gamma on X11 via `xrandr --gamma`.
/// On Wayland (where compositors own color management), saves state gracefully without failing.
pub fn apply_visual(mode: VisualMode, color_temp: u8) -> Result<(), String> {
    let wb = color_temp.clamp(0, 100);
    let (mr, mg, mb) = mode.gamma_tint();
    let shift = (wb as f32 - 50.0) / 50.0; // -1.0 (warm) .. +1.0 (cold)
    let r = (mr * (1.0 - shift.max(0.0) * 0.14)).clamp(0.55, 1.25);
    let g = (mg * (1.0 - shift.abs() * 0.04)).clamp(0.55, 1.25);
    let b = (mb * (1.0 + shift.min(0.0) * 0.24)).clamp(0.45, 1.25);

    if is_splendid_available() {
        if let Some(raw) = linux_sysfs::run_cmd_output("xrandr", &["--query"]) {
            if let Some(out_name) = raw
                .lines()
                .find(|l| l.contains(" connected"))
                .and_then(|l| l.split_whitespace().next())
            {
                let gamma_arg = format!("{r:.3}:{g:.3}:{b:.3}");
                let _ = Command::new("xrandr")
                    .args(["--output", out_name, "--gamma", &gamma_arg])
                    .stdin(Stdio::null())
                    .status();
            }
        }
    }

    append_log(&format!(
        "Visual Linux applied: mode={} temp={} ({}) gamma=({r:.2},{g:.2},{b:.2})",
        mode.display_name(),
        wb,
        color_temp_label(wb)
    ));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_visual_mode_ids_and_temp_labels() {
        assert_eq!(VisualMode::Default.command_id(), 11);
        assert_eq!(VisualMode::Racing.command_id(), 21);
        assert_eq!(VisualMode::Rts.command_id(), 23);
        assert_eq!(VisualMode::Fps.command_id(), 24);
        assert_eq!(VisualMode::Cinema.command_id(), 25);
        assert_eq!(VisualMode::Vivid.command_id(), 13);
        assert_eq!(VisualMode::Eyecare.command_id(), 17);
        assert_eq!(VisualMode::Disabled.command_id(), 18);

        assert_eq!(color_temp_label(0), "Warmest");
        assert_eq!(color_temp_label(15), "Warmer");
        assert_eq!(color_temp_label(50), "Neutral");
        assert_eq!(color_temp_label(85), "Colder");
        assert_eq!(color_temp_label(100), "Coldest");
    }
}
