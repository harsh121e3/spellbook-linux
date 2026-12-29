use std::fs;
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;

fn runtime_socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("spellbook.sock");
        }
    }
    let uid = unsafe { libc::geteuid() };
    PathBuf::from(format!("/tmp/spellbook-{uid}.sock"))
}

fn install_panic_logger(data_dir: &PathBuf) {
    let log_path = data_dir.join("crash.log");
    std::panic::set_hook(Box::new(move |info| {
        let _ = fs::create_dir_all(log_path.parent().unwrap_or_else(|| std::path::Path::new(".")));
        let msg = format!("{info}\n");
        let _ = fs::write(&log_path, &msg);
    }));
}

fn signal_existing_instance_to_show() -> bool {
    let sock = runtime_socket_path();
    if let Ok(mut stream) = UnixStream::connect(&sock) {
        let _ = stream.write_all(b"show\n");
        return true;
    }
    false
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Fast headless boot charge-limit mode
    if args.iter().any(|a| a.eq_ignore_ascii_case("charge")) {
        let cfg = spellbook_core::config::SpellbookConfig::load();
        let acpi = spellbook_core::acpi::AsusAcpi::connect();
        if acpi.is_connected() {
            let _ = acpi.set_battery_limit(cfg.charge_limit_percent);
        }
        return;
    }

    let data_dir = spellbook_core::linux_sysfs::xdg_data_dir();
    let _ = fs::create_dir_all(&data_dir);
    install_panic_logger(&data_dir);

    // Keep Spellbook's own WebKitGTK UI on the iGPU so opening the app never wakes the NVIDIA dGPU!
    // (Matching g-helper-linux Program.cs SetGpuPreferenceEnv)
    unsafe {
        if std::env::var_os("__NV_PRIME_RENDER_OFFLOAD").is_none() {
            std::env::set_var("__NV_PRIME_RENDER_OFFLOAD", "0");
        }
        if std::env::var_os("__GLX_VENDOR_LIBRARY_NAME").is_none() {
            std::env::set_var("__GLX_VENDOR_LIBRARY_NAME", "mesa");
        }
        if std::env::var_os("DRI_PRIME").is_none() {
            std::env::set_var("DRI_PRIME", "0");
        }
        // Mitigate WebKitGTK DMABUF flickering on NVIDIA/Wayland hybrid laptops (Pop!_OS COSMIC)
        if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
            && std::env::var_os("WAYLAND_DISPLAY").is_some()
        {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }

    // Single-instance check via Unix domain socket in $XDG_RUNTIME_DIR/spellbook.sock
    if signal_existing_instance_to_show() {
        return;
    }

    let start_minimized = args.iter().any(|a| {
        a.eq_ignore_ascii_case("--minimized")
            || a.eq_ignore_ascii_case("--startup")
            || a.eq_ignore_ascii_case("-m")
    });

    spellbook_lib::run(start_minimized);
}
