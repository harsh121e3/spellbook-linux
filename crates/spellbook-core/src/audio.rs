//! Linux PipeWire / PulseAudio microphone mute control (`wpctl` -> `pactl` fallback).

use std::process::{Command, Stdio};

pub fn is_mic_muted() -> Option<bool> {
    // 1. PipeWire WirePlumber (`wpctl get-volume @DEFAULT_AUDIO_SOURCE@`)
    if let Ok(out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .stdin(Stdio::null())
        .output()
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            return Some(text.contains("[MUTED]"));
        }
    }

    // 2. PulseAudio / PipeWire-Pulse (`pactl get-source-mute @DEFAULT_SOURCE@`)
    if let Ok(out) = Command::new("pactl")
        .args(["get-source-mute", "@DEFAULT_SOURCE@"])
        .stdin(Stdio::null())
        .output()
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
            if text.contains("yes") {
                return Some(true);
            }
            if text.contains("no") {
                return Some(false);
            }
        }
    }

    None
}

pub fn toggle_mic_mute() -> Result<bool, String> {
    if let Ok(status) = Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
        .stdin(Stdio::null())
        .status()
    {
        if status.success() {
            return Ok(is_mic_muted().unwrap_or(false));
        }
    }

    if let Ok(status) = Command::new("pactl")
        .args(["set-source-mute", "@DEFAULT_SOURCE@", "toggle"])
        .stdin(Stdio::null())
        .status()
    {
        if status.success() {
            return Ok(is_mic_muted().unwrap_or(false));
        }
    }

    Err("Could not toggle microphone mute (neither wpctl nor pactl succeeded)".to_string())
}
