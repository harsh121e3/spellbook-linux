# Spellbook for Linux

**Spellbook's visuals + `g-helper-linux`'s Linux hardware backend** — built in Rust + Tauri v2 + React for ASUS TUF & ROG laptops on Linux (tested on Zorin OS 18.2 GNOME X11 / Kernel 7.0 and Pop!_OS 26.04 COSMIC Wayland on ASUS TUF Gaming A16 FA607NUQ).

## What It Combines

- **100% of Spellbook's UI & Visuals** (`harsh121e3/spellbook`):
  - All 3 Regular Themes (`Classic`, `Material`, `Liquid Glass`) + 5 Exclusive Signature Themes (`Alabaster Wyrm`, `Arcane`, `Crimson Nocturne`, `Abyssal Deep`, `Neon Ronin`)
  - 5 Shared Home Layouts + 5 Theme-Exclusive Dashboards + Custom Theme Studio & Community Gallery
  - 8-Point Interactive Fan Curve Editor, Keyboard RGB Studio, Display & GPU Signal Path, Battery Care, Steam/Heroic/Lutris Game Launcher, Native Linux Controller Studio & Rumble Lab, Floating Telemetry HUD, and Native Linux Desktop Notifications (`notify-send` / `org.freedesktop.Notifications`)
- **Native Linux Hardware Backend** (ported from `utajum/g-helper-linux`):
  - **ASUS WMI, `asus-armoury` & Kernel 7.0 `platform-profile`**: Performance modes (`throttle_thermal_policy`, `/sys/class/platform-profile`, `platform_profile`, COSMIC/PPD D-Bus), `amd-pstate-epp` per-core CPU boost, live RAPL CPU wattage, CPU PPT limits (`ppt_pl1_spl`, `ppt_pl2_sppt`, `ppt_fppt`/`ppt_pl3_fppt`), NVIDIA Dynamic Boost & temp target (`nv_dynamic_boost`, `nv_temp_target`), Panel Overdrive (`panel_od`/`panel_overdrive`), MiniLED, Boot Sound.
  - **8-Point Custom Fan Curves & Fan RPM**: `asus_custom_fan_curve` hwmon (`pwm{1,2}_auto_point{1..8}_{temp,pwm}`) + `asus` hwmon (`fan1_input`, `fan2_input`), plus automatic Kernel 7.0 `Fn+F5` thermal-policy sync.
  - **Safe GPU Mode Switching (Eco / Standard / Optimized / Ultimate)**: Integrates `g-helper-linux`'s native `gpu-helper` (instant zero-reboot eBPF LSM dGPU hide filter + safe firmware `dgpu_disable` & `gpu_mux_mode` guards + NVML process scanner).
  - **Zero-Wake Telemetry**: Checks PCI `runtime_status` before polling NVML/`nvidia-smi` so sleeping dGPUs stay in D3cold.
  - **Keyboard RGB, Screen Sync, Audio Pulse & Hotkeys**: Zero-flicker `cmd=0` `asus::kbd_backlight/kbd_rgb_mode`, live X11 **Screen Sync**, live PipeWire **Audio Pulse**, zero-root X11 **Keypress Ripple / Typing Heat**, live X11 global hotkeys, **Software Fn-Lock (`F1–F10`)**, `Fn+F6` interactive screenshot, and instant ROG/M4 window raise on GNOME.
  - **Native Linux Controller Studio**: Zero-root `/dev/input/js*` joystick & `evdev` dual-motor rumble (`EVIOCSFF`/`EV_FF`) for USB & Bluetooth gamepads (works natively on WebKitGTK).
  - **Wayland & X11 Display Control**: Auto-detects `cosmic-randr`, `wlr-randr`, and `xrandr`, plus `/sys/class/backlight/*` brightness and XDG login autostart (`~/.config/autostart/spellbook.desktop`).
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
