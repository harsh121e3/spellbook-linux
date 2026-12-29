//! Live-reloadable global hotkey manager for Linux.
//! Stores active bindings; ASUS hardware Fn/M4 keys are handled natively via `asus_events` evdev.

use std::sync::{Arc, Mutex};

use spellbook_core::config::HotkeyBindings;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleWindow = 1,
    CyclePerformance = 3,
    CycleGpu = 4,
    ToggleRefreshRate = 5,
    CycleLightBrightness = 6,
    ToggleHud = 7,
    ToggleBatteryCap = 8,
}

pub struct HotkeyManager {
    bindings: Arc<Mutex<HotkeyBindings>>,
}

impl HotkeyManager {
    pub fn start<F>(initial: HotkeyBindings, _on_action: F) -> Self
    where
        F: Fn(HotkeyAction) + Send + 'static,
    {
        Self {
            bindings: Arc::new(Mutex::new(initial)),
        }
    }

    pub fn reload(&self, next: HotkeyBindings) {
        if let Ok(mut guard) = self.bindings.lock() {
            *guard = next;
        }
    }
}
