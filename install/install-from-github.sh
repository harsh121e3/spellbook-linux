#!/usr/bin/env bash
set -euo pipefail

# One-liner installer for Spellbook Linux (downloads latest GitHub release tarball and installs).
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/harsh121e3/spellbook-linux/main/install/install-from-github.sh | sudo bash

if [[ "${EUID:-$(id -u)}" -ne 0 ]]; then
    echo "Please run as root: curl -fsSL https://raw.githubusercontent.com/harsh121e3/spellbook-linux/main/install/install-from-github.sh | sudo bash" >&2
    exit 1
fi

REPO="harsh121e3/spellbook-linux"
URL="https://github.com/${REPO}/releases/latest/download/spellbook-linux-x86_64.tar.gz"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

echo "Downloading latest Spellbook Linux release from ${REPO}..."
curl -fsSL "$URL" -o "$TMP_DIR/spellbook-linux-x86_64.tar.gz"

echo "Extracting release bundle..."
tar -xzf "$TMP_DIR/spellbook-linux-x86_64.tar.gz" -C "$TMP_DIR"

echo "Running installer..."
bash "$TMP_DIR/install/install-linux.sh" "$@"
