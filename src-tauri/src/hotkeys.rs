//! Live-reloadable global hotkey manager for Linux.
//! Uses dynamic `libX11.so.6` (`XGrabKey` on root window) on X11 sessions for zero-root,
//! live-reloadable global shortcuts; gracefully falls back on Wayland (where compositors
//! own global shortcuts, while ASUS hardware Fn/M4 keys work everywhere via `asus_events` evdev).

use std::ffi::{c_char, c_int, c_uchar, c_uint, c_ulong, c_void, CString};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use spellbook_core::append_log;
use spellbook_core::config::{parse_hotkey_combo, HotkeyBindings, ParsedHotkey};
use spellbook_core::light_engine::{dispatch_fn_lock_action, FnLockAction};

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
    fn_lock: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
}

impl HotkeyManager {
    pub fn start<F>(initial: HotkeyBindings, initial_fn_lock: bool, on_action: F) -> Self
    where
        F: Fn(HotkeyAction) + Send + 'static,
    {
        let bindings = Arc::new(Mutex::new(initial));
        let fn_lock = Arc::new(AtomicBool::new(initial_fn_lock));
        let generation = Arc::new(AtomicU64::new(1));

        let b_clone = bindings.clone();
        let f_clone = fn_lock.clone();
        let g_clone = generation.clone();
        let _ = std::thread::Builder::new()
            .name("spellbook-x11-hotkeys".into())
            .spawn(move || {
                run_x11_hotkey_loop(b_clone, f_clone, g_clone, on_action);
            });

        Self {
            bindings,
            fn_lock,
            generation,
        }
    }

    pub fn reload(&self, next: HotkeyBindings) {
        if let Ok(mut guard) = self.bindings.lock() {
            *guard = next;
        }
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn set_fn_lock(&self, enabled: bool) {
        let prev = self.fn_lock.swap(enabled, Ordering::SeqCst);
        if prev != enabled {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }
}

#[repr(C)]
struct XKeyEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut c_void,
    window: c_ulong,
    root: c_ulong,
    subwindow: c_ulong,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    keycode: c_uint,
    same_screen: c_int,
}

#[repr(C)]
union XEvent {
    type_: c_int,
    xkey: std::mem::ManuallyDrop<XKeyEvent>,
    pad: [CLongCompat; 24],
}

#[cfg(target_pointer_width = "64")]
type CLongCompat = i64;
#[cfg(target_pointer_width = "32")]
type CLongCompat = i32;

const KEY_PRESS: c_int = 2;
const GRAB_MODE_ASYNC: c_int = 1;
const ANY_KEY: c_int = 0;
const ANY_MODIFIER: c_uint = 1 << 15;

const X_SHIFT_MASK: c_uint = 1 << 0;
const X_LOCK_MASK: c_uint = 1 << 1; // CapsLock
const X_CONTROL_MASK: c_uint = 1 << 2;
const X_MOD1_MASK: c_uint = 1 << 3; // Alt
const X_MOD2_MASK: c_uint = 1 << 4; // NumLock
const X_MOD4_MASK: c_uint = 1 << 6; // Super

type XErrorHandlerFn = extern "C" fn(*mut c_void, *mut c_void) -> c_int;

extern "C" fn ignore_x11_error(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    0
}

fn parsed_to_x11_keysym(parsed: ParsedHotkey) -> Option<c_ulong> {
    let vk = parsed.vk;
    if (b'A' as u32..=b'Z' as u32).contains(&vk) {
        Some((vk + 32) as c_ulong) // XK_a .. XK_z
    } else if (b'0' as u32..=b'9' as u32).contains(&vk) {
        Some(vk as c_ulong)
    } else if (0x70..=0x7B).contains(&vk) {
        Some((0xFFBE + (vk - 0x70)) as c_ulong) // XK_F1 .. XK_F12
    } else {
        None
    }
}

fn parsed_to_x11_mods(parsed: ParsedHotkey) -> c_uint {
    let mut m = 0u32;
    if (parsed.modifiers & 0x0001) != 0 {
        m |= X_MOD1_MASK;
    }
    if (parsed.modifiers & 0x0002) != 0 {
        m |= X_CONTROL_MASK;
    }
    if (parsed.modifiers & 0x0004) != 0 {
        m |= X_SHIFT_MASK;
    }
    if (parsed.modifiers & 0x0008) != 0 {
        m |= X_MOD4_MASK;
    }
    m
}

struct X11Api {
    _lib: *mut c_void,
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    default_root_window: unsafe extern "C" fn(*mut c_void) -> c_ulong,
    connection_number: unsafe extern "C" fn(*mut c_void) -> c_int,
    keysym_to_keycode: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_uchar,
    grab_key: unsafe extern "C" fn(*mut c_void, c_int, c_uint, c_ulong, c_int, c_int, c_int) -> c_int,
    ungrab_key: unsafe extern "C" fn(*mut c_void, c_int, c_uint, c_ulong) -> c_int,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    pending: unsafe extern "C" fn(*mut c_void) -> c_int,
    next_event: unsafe extern "C" fn(*mut c_void, *mut XEvent) -> c_int,
    set_error_handler: unsafe extern "C" fn(XErrorHandlerFn) -> *mut c_void,
}

unsafe fn load_sym<T>(lib: *mut c_void, name: &str) -> Option<T> {
    let c = CString::new(name).ok()?;
    let ptr = unsafe { libc::dlsym(lib, c.as_ptr()) };
    if ptr.is_null() {
        None
    } else {
        Some(unsafe { std::mem::transmute_copy(&ptr) })
    }
}

fn load_x11() -> Option<X11Api> {
    let lib_name = CString::new("libX11.so.6").ok()?;
    let lib = unsafe { libc::dlopen(lib_name.as_ptr(), libc::RTLD_LAZY) };
    if lib.is_null() {
        return None;
    }
    unsafe {
        Some(X11Api {
            _lib: lib,
            open_display: load_sym(lib, "XOpenDisplay")?,
            close_display: load_sym(lib, "XCloseDisplay")?,
            default_root_window: load_sym(lib, "XDefaultRootWindow")?,
            connection_number: load_sym(lib, "XConnectionNumber")?,
            keysym_to_keycode: load_sym(lib, "XKeysymToKeycode")?,
            grab_key: load_sym(lib, "XGrabKey")?,
            ungrab_key: load_sym(lib, "XUngrabKey")?,
            flush: load_sym(lib, "XFlush")?,
            pending: load_sym(lib, "XPending")?,
            next_event: load_sym(lib, "XNextEvent")?,
            set_error_handler: load_sym(lib, "XSetErrorHandler")?,
        })
    }
}

enum GrabTarget {
    Hotkey(HotkeyAction),
    FnLock(FnLockAction),
}

fn run_x11_hotkey_loop<F>(
    bindings: Arc<Mutex<HotkeyBindings>>,
    fn_lock: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    on_action: F,
) where
    F: Fn(HotkeyAction) + Send + 'static,
{
    // Skip X11 grabbing on pure Wayland sessions (XWayland grabs don't receive global Wayland keys)
    let is_wayland = std::env::var("XDG_SESSION_TYPE")
        .map(|v| v.eq_ignore_ascii_case("wayland"))
        .unwrap_or(false)
        && std::env::var_os("WAYLAND_DISPLAY").is_some();
    if is_wayland || std::env::var_os("DISPLAY").is_none() {
        return;
    }

    let Some(x11) = load_x11() else {
        append_log("Global hotkeys: libX11.so.6 not found, skipping X11 key grabs");
        return;
    };

    unsafe {
        (x11.set_error_handler)(ignore_x11_error);
    }
    let dpy = unsafe { (x11.open_display)(std::ptr::null()) };
    if dpy.is_null() {
        append_log("Global hotkeys: XOpenDisplay failed");
        return;
    }

    let root = unsafe { (x11.default_root_window)(dpy) };
    let fd = unsafe { (x11.connection_number)(dpy) };

    let mut active_grabs: Vec<(c_uint, c_uint, GrabTarget)> = Vec::new();
    let mut applied_gen = 0u64;

    loop {
        let cur_gen = generation.load(Ordering::SeqCst);
        if cur_gen != applied_gen {
            unsafe {
                (x11.ungrab_key)(dpy, ANY_KEY, ANY_MODIFIER, root);
            }
            active_grabs.clear();

            let lock_variants = [0, X_LOCK_MASK, X_MOD2_MASK, X_LOCK_MASK | X_MOD2_MASK];

            if let Ok(cfg) = bindings.lock().map(|g| g.clone()) {
                let pairs = [
                    (&cfg.toggle_window, HotkeyAction::ToggleWindow),
                    (&cfg.cycle_performance, HotkeyAction::CyclePerformance),
                    (&cfg.cycle_gpu, HotkeyAction::CycleGpu),
                    (&cfg.toggle_refresh_rate, HotkeyAction::ToggleRefreshRate),
                    (&cfg.cycle_light_brightness, HotkeyAction::CycleLightBrightness),
                    (&cfg.toggle_hud, HotkeyAction::ToggleHud),
                    (&cfg.toggle_battery_cap, HotkeyAction::ToggleBatteryCap),
                ];

                for (combo, action) in pairs {
                    if combo.trim().is_empty() {
                        continue;
                    }
                    if let Ok(parsed) = parse_hotkey_combo(combo) {
                        if let Some(keysym) = parsed_to_x11_keysym(parsed) {
                            let kc = unsafe { (x11.keysym_to_keycode)(dpy, keysym) };
                            if kc != 0 {
                                let mods = parsed_to_x11_mods(parsed);
                                for extra in lock_variants {
                                    unsafe {
                                        (x11.grab_key)(
                                            dpy,
                                            kc as c_int,
                                            mods | extra,
                                            root,
                                            0,
                                            GRAB_MODE_ASYNC,
                                            GRAB_MODE_ASYNC,
                                        );
                                    }
                                }
                                active_grabs.push((kc as c_uint, mods, GrabTarget::Hotkey(action)));
                            }
                        }
                    }
                }
            }

            // Software Fn-Lock (ASUS TUF F1-F10): grab ONLY bare keys (mods=0) so Alt+F4, Ctrl+F5, etc. stay untouched!
            let fn_enabled = fn_lock.load(Ordering::SeqCst);
            if fn_enabled {
                const FN_MAP: &[(c_ulong, FnLockAction)] = &[
                    (0xFFBE, FnLockAction::VolumeMute),       // F1
                    (0xFFBF, FnLockAction::KbLightDown),      // F2
                    (0xFFC0, FnLockAction::KbLightUp),        // F3
                    (0xFFC1, FnLockAction::CycleLightMode),   // F4
                    (0xFFC2, FnLockAction::CyclePerformance), // F5
                    (0xFFC3, FnLockAction::Screenshot),       // F6
                    (0xFFC4, FnLockAction::BrightnessDown),   // F7
                    (0xFFC5, FnLockAction::BrightnessUp),     // F8
                    (0xFFC7, FnLockAction::ToggleTouchpad),   // F10
                ];
                for &(keysym, fn_act) in FN_MAP {
                    let kc = unsafe { (x11.keysym_to_keycode)(dpy, keysym) };
                    if kc != 0 {
                        for extra in lock_variants {
                            unsafe {
                                (x11.grab_key)(
                                    dpy,
                                    kc as c_int,
                                    extra,
                                    root,
                                    0,
                                    GRAB_MODE_ASYNC,
                                    GRAB_MODE_ASYNC,
                                );
                            }
                        }
                        active_grabs.push((kc as c_uint, 0, GrabTarget::FnLock(fn_act)));
                    }
                }
            }

            unsafe {
                (x11.flush)(dpy);
            }
            applied_gen = cur_gen;
            append_log(&format!(
                "Global X11 hotkeys registered: {} grab(s) (fn_lock={fn_enabled})",
                active_grabs.len()
            ));
        }

        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, 150) };
        if ready < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if ready == 0 {
            continue;
        }
        if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
            break;
        }

        while unsafe { (x11.pending)(dpy) } > 0 {
            let mut ev: XEvent = unsafe { std::mem::zeroed() };
            unsafe {
                (x11.next_event)(dpy, &mut ev);
            }
            let ev_type = unsafe { ev.type_ };
            if ev_type == KEY_PRESS {
                let kc = unsafe { ev.xkey.keycode };
                let state = unsafe { ev.xkey.state } & !(X_LOCK_MASK | X_MOD2_MASK);
                let clean_mods = state & (X_SHIFT_MASK | X_CONTROL_MASK | X_MOD1_MASK | X_MOD4_MASK);
                if let Some((_, _, target)) = active_grabs
                    .iter()
                    .find(|&&(k, m, _)| k == kc && m == clean_mods)
                {
                    match *target {
                        GrabTarget::Hotkey(action) => on_action(action),
                        GrabTarget::FnLock(fn_act) => dispatch_fn_lock_action(fn_act),
                    }
                }
            }
        }
    }

    unsafe {
        (x11.ungrab_key)(dpy, ANY_KEY, ANY_MODIFIER, root);
        (x11.close_display)(dpy);
    }
}

#[repr(C)]
struct XWindowAttrsMini {
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    _pad: [u8; 256],
}

#[repr(C)]
struct XClientMessageEvent {
    type_: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut c_void,
    window: c_ulong,
    message_type: c_ulong,
    format: c_int,
    data: [CLongCompat; 5],
}

/// Raises and focuses Spellbook's main window on X11 using EWMH `_NET_ACTIVE_WINDOW`
/// with `source_indication = 2` (pager/panel), which bypasses GNOME Shell / Mutter's
/// focus-stealing prevention ("Spellbook is ready" notification).
pub fn x11_activate_main_window() {
    if std::env::var_os("DISPLAY").is_none() {
        return;
    }
    let Ok(lib_name) = CString::new("libX11.so.6") else {
        return;
    };
    let lib = unsafe { libc::dlopen(lib_name.as_ptr(), libc::RTLD_LAZY) };
    if lib.is_null() {
        return;
    }

    type OpenDisplayFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type CloseDisplayFn = unsafe extern "C" fn(*mut c_void) -> c_int;
    type DefaultRootFn = unsafe extern "C" fn(*mut c_void) -> c_ulong;
    type InternAtomFn = unsafe extern "C" fn(*mut c_void, *const c_char, c_int) -> c_ulong;
    type GetPropFn = unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_ulong,
        CLongCompat,
        CLongCompat,
        c_int,
        c_ulong,
        *mut c_ulong,
        *mut c_int,
        *mut c_ulong,
        *mut c_ulong,
        *mut *mut u8,
    ) -> c_int;
    type GetAttrsFn = unsafe extern "C" fn(*mut c_void, c_ulong, *mut XWindowAttrsMini) -> c_int;
    type SendEventFn = unsafe extern "C" fn(*mut c_void, c_ulong, c_int, CLongCompat, *mut c_void) -> c_int;
    type MapRaisedFn = unsafe extern "C" fn(*mut c_void, c_ulong) -> c_int;
    type FlushFn = unsafe extern "C" fn(*mut c_void) -> c_int;
    type FreeFn = unsafe extern "C" fn(*mut c_void) -> c_int;
    type SetErrFn = unsafe extern "C" fn(XErrorHandlerFn) -> *mut c_void;

    let (
        Some(open_display),
        Some(close_display),
        Some(default_root),
        Some(intern_atom),
        Some(get_prop),
        Some(get_attrs),
        Some(send_event),
        Some(map_raised),
        Some(flush),
        Some(xfree),
        Some(set_err),
    ) = (unsafe {
        (
            load_sym::<OpenDisplayFn>(lib, "XOpenDisplay"),
            load_sym::<CloseDisplayFn>(lib, "XCloseDisplay"),
            load_sym::<DefaultRootFn>(lib, "XDefaultRootWindow"),
            load_sym::<InternAtomFn>(lib, "XInternAtom"),
            load_sym::<GetPropFn>(lib, "XGetWindowProperty"),
            load_sym::<GetAttrsFn>(lib, "XGetWindowAttributes"),
            load_sym::<SendEventFn>(lib, "XSendEvent"),
            load_sym::<MapRaisedFn>(lib, "XMapRaised"),
            load_sym::<FlushFn>(lib, "XFlush"),
            load_sym::<FreeFn>(lib, "XFree"),
            load_sym::<SetErrFn>(lib, "XSetErrorHandler"),
        )
    })
    else {
        return;
    };

    unsafe {
        set_err(ignore_x11_error);
    }
    let dpy = unsafe { open_display(std::ptr::null()) };
    if dpy.is_null() {
        return;
    }

    let root = unsafe { default_root(dpy) };
    let Ok(c_clients) = CString::new("_NET_CLIENT_LIST") else {
        unsafe { close_display(dpy) };
        return;
    };
    let Ok(c_pid) = CString::new("_NET_WM_PID") else {
        unsafe { close_display(dpy) };
        return;
    };
    let Ok(c_active) = CString::new("_NET_ACTIVE_WINDOW") else {
        unsafe { close_display(dpy) };
        return;
    };

    let atom_clients = unsafe { intern_atom(dpy, c_clients.as_ptr(), 0) };
    let atom_pid = unsafe { intern_atom(dpy, c_pid.as_ptr(), 0) };
    let atom_active = unsafe { intern_atom(dpy, c_active.as_ptr(), 0) };

    let my_pid = std::process::id() as c_ulong;
    let mut actual_type: c_ulong = 0;
    let mut actual_format: c_int = 0;
    let mut nitems: c_ulong = 0;
    let mut bytes_after: c_ulong = 0;
    let mut data_ptr: *mut u8 = std::ptr::null_mut();

    let status = unsafe {
        get_prop(
            dpy,
            root,
            atom_clients,
            0,
            4096,
            0,
            0, // AnyPropertyType
            &mut actual_type,
            &mut actual_format,
            &mut nitems,
            &mut bytes_after,
            &mut data_ptr,
        )
    };

    if status == 0 && !data_ptr.is_null() && actual_format == 32 && nitems > 0 {
        let windows = unsafe { std::slice::from_raw_parts(data_ptr as *const c_ulong, nitems as usize) };
        for &w in windows {
            let mut p_type: c_ulong = 0;
            let mut p_fmt: c_int = 0;
            let mut p_n: c_ulong = 0;
            let mut p_after: c_ulong = 0;
            let mut p_ptr: *mut u8 = std::ptr::null_mut();
            let ps = unsafe {
                get_prop(
                    dpy,
                    w,
                    atom_pid,
                    0,
                    1,
                    0,
                    0,
                    &mut p_type,
                    &mut p_fmt,
                    &mut p_n,
                    &mut p_after,
                    &mut p_ptr,
                )
            };
            let matches_pid = if ps == 0 && !p_ptr.is_null() && p_n >= 1 {
                let win_pid = unsafe { *(p_ptr as *const c_ulong) };
                win_pid == my_pid
            } else {
                false
            };
            if !p_ptr.is_null() {
                unsafe { xfree(p_ptr as *mut c_void) };
            }
            if !matches_pid {
                continue;
            }
            // Only activate the main Spellbook window (skip small HUD/overlay windows)
            let mut attrs: XWindowAttrsMini = unsafe { std::mem::zeroed() };
            if unsafe { get_attrs(dpy, w, &mut attrs) } != 0 && attrs.width >= 800 && attrs.height >= 450 {
                let mut ev = XClientMessageEvent {
                    type_: 33, // ClientMessage
                    serial: 0,
                    send_event: 1,
                    display: dpy,
                    window: w,
                    message_type: atom_active,
                    format: 32,
                    data: [2, 0, 0, 0, 0], // 2 = pager/WM source indication (bypasses "is ready")
                };
                const SUBSTRUCTURE_MASK: CLongCompat = (1 << 20) | (1 << 19);
                unsafe {
                    map_raised(dpy, w);
                    send_event(dpy, root, 0, SUBSTRUCTURE_MASK, &mut ev as *mut _ as *mut c_void);
                    flush(dpy);
                }
                break;
            }
        }
        unsafe { xfree(data_ptr as *mut c_void) };
    }

    unsafe {
        close_display(dpy);
    }
}
