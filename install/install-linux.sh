#!/usr/bin/env bash
set -euo pipefail

if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    echo "Please run as root: sudo $0" >&2
    exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
DIST_DIR="$ROOT_DIR/dist"
if [[ ! -f "$DIST_DIR/spellbook" && -f "$ROOT_DIR/spellbook" ]]; then
    DIST_DIR="$ROOT_DIR"
fi

if [[ "${1:-}" == "--uninstall" ]]; then
    echo "Uninstalling Spellbook Linux system files..."
    rm -rf /opt/spellbook /usr/local/lib/spellbook
    rm -f /usr/local/bin/spellbook
    rm -f /etc/udev/rules.d/90-spellbook.rules
    rm -f /etc/sudoers.d/zz-spellbook-gpu
    rm -f /usr/share/applications/spellbook.desktop
    rm -f /usr/share/icons/hicolor/256x256/apps/spellbook.png
    if [[ -n "${SUDO_USER:-}" ]]; then
        USER_HOME="$(getent passwd "$SUDO_USER" | cut -d: -f6 || true)"
        [[ -n "$USER_HOME" ]] && rm -f "$USER_HOME/.config/autostart/spellbook.desktop"
    fi
    udevadm control --reload-rules && udevadm trigger || true
    echo "Done. User config in ~/.config/spellbook was preserved."
    exit 0
fi

if [[ ! -f "$DIST_DIR/spellbook" ]]; then
    echo "dist/spellbook not found. Run ./build-linux.sh first." >&2
    exit 1
fi

echo "Installing Spellbook Linux..."
install -d -m 755 /opt/spellbook /usr/local/lib/spellbook
install -m 755 "$DIST_DIR/spellbook" /opt/spellbook/spellbook
ln -sf /opt/spellbook/spellbook /usr/local/bin/spellbook

if [[ -f "$DIST_DIR/gpu-helper" ]]; then
    install -o root -g root -m 755 "$DIST_DIR/gpu-helper" /usr/local/lib/spellbook/gpu-helper
    # Single bare-path NOPASSWD sudoers entry matching utajum/g-helper-linux security model
    cat > /etc/sudoers.d/zz-spellbook-gpu <<'EOF'
# Spellbook Linux privileged GPU helper (validated subcommand whitelist)
ALL ALL=(root) NOPASSWD: /usr/local/lib/spellbook/gpu-helper
EOF
    chmod 440 /etc/sudoers.d/zz-spellbook-gpu
    visudo -cf /etc/sudoers.d/zz-spellbook-gpu
fi

if [[ -f "$DIST_DIR/ryzenadj" ]]; then
    install -m 755 "$DIST_DIR/ryzenadj" /usr/local/lib/spellbook/ryzenadj
fi
if [[ -f "$DIST_DIR/wlr-randr" ]]; then
    install -m 755 "$DIST_DIR/wlr-randr" /usr/local/lib/spellbook/wlr-randr
fi

# Install ASUS/hardware udev rules (derived from utajum/g-helper-linux 90-ghelper.rules)
install -m 644 "$SCRIPT_DIR/90-ghelper.rules" /etc/udev/rules.d/90-spellbook.rules
udevadm control --reload-rules
udevadm trigger --action=change
udevadm settle --timeout=5 2>/dev/null || true

# Apply permissions immediately to existing sysfs nodes so Spellbook works without reboot
for f in \
    /sys/class/platform-profile/platform-profile-*/profile \
    /sys/firmware/acpi/platform_profile \
    /sys/devices/system/cpu/cpu*/cpufreq/boost \
    /sys/devices/system/cpu/cpu*/cpufreq/energy_performance_preference \
    /sys/class/firmware-attributes/asus-armoury/attributes/*/current_value \
    /sys/class/power_supply/BAT*/charge_control_end_threshold; do
    [[ -f "$f" ]] && chmod 0666 "$f" 2>/dev/null || true
done
[[ -f /sys/class/powercap/intel-rapl:0/energy_uj ]] && chmod 0444 /sys/class/powercap/intel-rapl:0/energy_uj 2>/dev/null || true

# Desktop entry & icon
install -d -m 755 /usr/share/applications /usr/share/icons/hicolor/256x256/apps
install -m 644 "$SCRIPT_DIR/spellbook.desktop" /usr/share/applications/spellbook.desktop
install -m 644 "$ROOT_DIR/src-tauri/icons/icon.png" /usr/share/icons/hicolor/256x256/apps/spellbook.png
update-desktop-database /usr/share/applications 2>/dev/null || true

# Enable XDG autostart on login (minimized to tray) for the invoking user
if [[ -n "${SUDO_USER:-}" && "$SUDO_USER" != "root" ]]; then
    USER_HOME="$(getent passwd "$SUDO_USER" | cut -d: -f6 || true)"
    if [[ -n "$USER_HOME" && -d "$USER_HOME" ]]; then
        AUTOSTART_DIR="$USER_HOME/.config/autostart"
        install -d -m 755 -o "$SUDO_USER" -g "$SUDO_USER" "$AUTOSTART_DIR"
        cat > "$AUTOSTART_DIR/spellbook.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Spellbook
Comment=ASUS TUF & ROG Hardware Control Center for Linux
Exec=/usr/local/bin/spellbook --minimized
Icon=spellbook
Terminal=false
StartupNotify=false
Categories=Utility;System;HardwareSettings;
X-GNOME-Autostart-enabled=true
X-GNOME-Autostart-Delay=3
EOF
        chown "$SUDO_USER:$SUDO_USER" "$AUTOSTART_DIR/spellbook.desktop"
        chmod 644 "$AUTOSTART_DIR/spellbook.desktop"
    fi
fi

echo ""
echo "Spellbook Linux installed!"
echo "  Launch from app menu or run: spellbook"
