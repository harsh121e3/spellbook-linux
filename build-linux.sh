#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DIST_DIR="$SCRIPT_DIR/dist"

echo "=== Spellbook Linux Build ==="

# 1. Build vendor/gpu-helper (from utajum/g-helper-linux)
GPU_HELPER_DIR="$SCRIPT_DIR/vendor/gpu-helper"
if command -v cc &>/dev/null; then
    echo "[1/4] Building gpu-helper..."
    (
        cd "$GPU_HELPER_DIR"
        BPF_DEFINE=""
        rm -f bpf_blob.h
        if command -v clang &>/dev/null && clang -print-targets 2>/dev/null | grep -q bpf; then
            if clang -O2 -g -Wall -target bpf -D__TARGET_ARCH_x86 \
                -c bpf/ghelper_gpublock.bpf.c -o bpf/ghelper_gpublock.bpf.o 2>/dev/null; then
                {
                    printf 'unsigned char gh_bpf_obj[] = {\n'
                    od -An -tx1 -v bpf/ghelper_gpublock.bpf.o \
                        | awk '{for(i=1;i<=NF;i++) printf "0x%s,", $i; print ""}'
                    printf '};\nunsigned int gh_bpf_obj_len = %s;\n' \
                        "$(stat -c%s bpf/ghelper_gpublock.bpf.o)"
                } > bpf_blob.h
                BPF_DEFINE="-DGH_HAVE_BPF_BLOB"
                echo "  eBPF dGPU block filter embedded."
            fi
        fi
        HELPER_SRCS="process_ops.c nvidia_ops.c pci_ops.c wmi_ops.c ec_ops.c msr_ops.c lenovo_ops.c bpf_ops.c lsm_ops.c"
        cc -O2 -Wall -Wno-unused-result -DNDEBUG $BPF_DEFINE \
            -o gpu-helper gpu-helper.c $HELPER_SRCS -ldl
        strip gpu-helper || true
    )
fi

# 2. Build vendor/wlr-randr (optional Wayland fallback alongside cosmic-randr)
WLR_DIR="$SCRIPT_DIR/vendor/wlr-randr"
if command -v wayland-scanner &>/dev/null && command -v cc &>/dev/null; then
    echo "[2/4] Building wlr-randr..."
    (
        cd "$WLR_DIR"
        wayland-scanner client-header \
            protocol/wlr-output-management-unstable-v1.xml \
            wlr-output-management-unstable-v1-client-protocol.h
        wayland-scanner private-code \
            protocol/wlr-output-management-unstable-v1.xml \
            wlr-output-management-unstable-v1-protocol.c
        cc -O2 -o wlr-randr main.c wlr-output-management-unstable-v1-protocol.c \
            -I. -lwayland-client -lm
        strip wlr-randr || true
    ) || echo "  NOTE: wlr-randr skipped (cosmic-randr / xrandr will be used)."
fi

# 3. Build React + Vite frontend
echo "[3/4] Building Spellbook UI..."
(
    cd "$SCRIPT_DIR/ui"
    if [[ ! -d node_modules ]]; then
        npm ci || npm install
    fi
    npm run build
)

# 4. Build Rust Tauri v2 Linux binary
echo "[4/4] Building Spellbook Rust binary..."
(
    cd "$SCRIPT_DIR"
    cargo build --release -p spellbook
)

rm -rf "$DIST_DIR"
mkdir -p "$DIST_DIR"
cp "$SCRIPT_DIR/target/release/spellbook" "$DIST_DIR/spellbook"
chmod +x "$DIST_DIR/spellbook"

if [[ -f "$GPU_HELPER_DIR/gpu-helper" ]]; then
    cp "$GPU_HELPER_DIR/gpu-helper" "$DIST_DIR/gpu-helper"
    chmod +x "$DIST_DIR/gpu-helper"
fi
if [[ -f "$WLR_DIR/wlr-randr" ]]; then
    cp "$WLR_DIR/wlr-randr" "$DIST_DIR/wlr-randr"
    chmod +x "$DIST_DIR/wlr-randr"
fi
if [[ -f "$SCRIPT_DIR/vendor/ryzenadj/ryzenadj" ]]; then
    cp "$SCRIPT_DIR/vendor/ryzenadj/ryzenadj" "$DIST_DIR/ryzenadj"
    chmod +x "$DIST_DIR/ryzenadj"
fi

echo ""
echo "=== Build Complete ==="
ls -lh "$DIST_DIR"
echo ""
echo "Run directly:  $DIST_DIR/spellbook"
echo "Install udev + gpu-helper + desktop entry:  sudo $SCRIPT_DIR/install/install-linux.sh"
