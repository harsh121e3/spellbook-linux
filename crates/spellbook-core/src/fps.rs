//! Linux FPS telemetry monitor (replaces Windows ETW/DXGI `EtwFpsMonitor`).

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static FPS_NEEDED: AtomicBool = AtomicBool::new(false);
static TARGET_PID: AtomicU32 = AtomicU32::new(0);

pub fn ensure_started() {}

pub fn set_fps_needed(needed: bool) {
    FPS_NEEDED.store(needed, Ordering::Relaxed);
}

pub fn set_target_pid(pid: u32) {
    TARGET_PID.store(pid, Ordering::Relaxed);
}

pub fn is_etw_active() -> bool {
    false
}

pub fn sample_live_fps(_foreground_pid: Option<u32>) -> Option<u32> {
    None
}
