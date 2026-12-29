# Spellbook for Linux

**Spellbook's visuals + `g-helper-linux`'s Linux hardware backend** — built in Rust + Tauri v2 + React for ASUS TUF & ROG laptops on Linux (tested on Pop!_OS 26.04 COSMIC Wayland / Kernel 7.2 on ASUS TUF Gaming A16 FA607NUQ).

## What It Combines

- **100% of Spellbook's UI & Visuals** (`harsh121e3/spellbook`):
  - All 3 Regular Themes (`Classic`, `Material`, `Liquid Glass`) + 5 Exclusive Signature Themes (`Alabaster Wyrm`, `Arcane`, `Crimson Nocturne`, `Abyssal Deep`, `Neon Ronin`)
  - 5 Shared Home Layouts + 5 Theme-Exclusive Dashboards + Custom Theme Studio & Community Gallery
  - 8-Point Interactive Fan Curve Editor, Keyboard RGB Studio, Display & GPU Signal Path, Battery Care, Steam Game Launcher, Controller Tester, Floating HUD Strip, and Coalesced Toasts
- **Native Linux Hardware Backend** (ported from `utajum/g-helper-linux`):
  - **ASUS WMI & `asus-armoury` firmware-attributes**: Performance modes (`throttle_thermal_policy`, `platform_profile`, COSMIC `net.hadess.PowerProfiles`), CPU PPT limits (`ppt_pl1_spl`, `ppt_pl2_sppt`, `ppt_fppt`/`ppt_pl3_fppt`), NVIDIA Dynamic Boost & temp target (`nv_dynamic_boost`, `nv_temp_target`), Panel Overdrive (`panel_od`/`panel_overdrive`), MiniLED, Boot Sound.
  - **8-Point Custom Fan Curves & Fan RPM**: `asus_custom_fan_curve` hwmon (`pwm{1,2}_auto_point{1..8}_{temp,pwm}`) + `asus` hwmon (`fan1_input`, `fan2_input`).
  - **Safe GPU Mode Switching (Eco / Standard / Optimized / Ultimate)**: Integrates `g-helper-linux`'s native `gpu-helper` (instant zero-reboot eBPF LSM dGPU hide filter + safe firmware `dgpu_disable` & `gpu_mux_mode` guards + NVML process scanner).
  - **Zero-Wake Telemetry**: Checks PCI `runtime_status` before polling NVML/`nvidia-smi` so sleeping dGPUs stay in D3cold.
  - **Keyboard RGB & Evdev Hotkeys**: `asus::kbd_backlight/{brightness,kbd_rgb_mode,kbd_rgb_state}` + ASUS `0x0B05` USB HID + evdev Fn/M4 hotkeys + 13 live software RGB effects.
  - **Wayland & X11 Display Control**: Auto-detects `cosmic-randr` (Pop!_OS COSMIC), `wlr-randr`, and `xrandr`, plus `/sys/class/backlight/*` brightness.
  - **Battery Care**: `/sys/class/power_supply/BAT*` (`charge_control_end_threshold`, Charge Once to 100%, wear/cycle health, wattage, barrel vs USB-C detection).

## Quick Install (Prebuilt Binary + udev + gpu-helper)

Install the latest release on any Linux distro (Ubuntu / Pop!_OS / Debian / Fedora / Arch) with one command:

```bash
curl -fsSL https://raw.githubusercontent.com/harsh121e3/spellbook-linux/main/install/install-from-github.sh | sudo bash
```

Optional — enable instant zero-reboot eBPF GPU Eco mode (reboot once after running):

```bash
sudo /usr/local/lib/spellbook/gpu-helper lsm-enable
```

## Build from Source (Ubuntu / Pop!_OS / Debian)

```bash
sudo apt install build-essential pkg-config clang \
  libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev \
  librsvg2-dev libudev-dev libhidapi-dev libwayland-dev curl zenity
```

Plus Rust (`rustup`) and Node.js 20+.

```bash
git clone https://github.com/harsh121e3/spellbook-linux.git
cd spellbook-linux
./build-linux.sh
sudo ./install/install-linux.sh
```

Run directly after building:

```bash
./dist/spellbook
```

## License

GPL-3.0-or-later (matching both `harsh121e3/spellbook` and `utajum/g-helper-linux`).
