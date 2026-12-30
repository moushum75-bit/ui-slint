#!/usr/bin/env bash
# Build the UI on the Raspberry Pi 3 B+ itself, as user rbd (Raspberry Pi OS / Debian 13, 64-bit).
# One binary that runs in graphics mode (Wayland / X11 / cage) AND in console mode (no desktop).
#   ./scripts/build-on-pi.sh            build and install
#   ./scripts/build-on-pi.sh --no-install
# The first build takes a long time on a 1 GB Pi 3 B+ (plan for 1-3 hours); later builds only
# rebuild what changed.
set -euo pipefail
cd "$(dirname "$0")/.."

DEST="${DEST:-/home/rbd/Motiur/freqmon-ui}"
INSTALL=1; [ "${1:-}" = "--no-install" ] && INSTALL=0

echo "== 1/5  system packages"
sudo apt-get update
sudo apt-get install -y build-essential pkg-config curl git \
    libudev-dev libinput-dev libgbm-dev libdrm-dev libxkbcommon-dev \
    libfontconfig-dev libfreetype-dev libegl-dev libgles-dev

echo "== 2/5  memory (the compiler needs about 1.5 GB: RAM + swap)"
total=$(awk '/MemTotal|SwapTotal/ {s+=$2} END {print int(s/1024)}' /proc/meminfo)
echo "RAM + swap = ${total} MB"
if [ "$total" -lt 2500 ]; then
    echo "Less than 2.5 GB. A 2 GB swap file is needed or the build may be killed (out of memory)."
    read -r -p "Create /swapfile-build (2 GB) now? [y/N] " yn
    if [ "$yn" = "y" ] || [ "$yn" = "Y" ]; then
        sudo fallocate -l 2G /swapfile-build && sudo chmod 600 /swapfile-build
        sudo mkswap /swapfile-build && sudo swapon /swapfile-build
        echo "Swap file is on until the next reboot. Remove later: sudo swapoff /swapfile-build && sudo rm /swapfile-build"
    fi
fi

echo "== 3/5  Rust (rustup; the distribution's cargo is too old for Slint 1.19)"
if ! command -v cargo >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
fi
# shellcheck disable=SC1091
. "$HOME/.cargo/env"
rustc --version

echo "== 4/5  build (profile 'pi': no LTO, small code units -> low memory)"
CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" cargo build --profile pi --features pi

BIN="target/pi/ui-slint"
ls -l "$BIN"

if [ "$INSTALL" = 1 ]; then
    echo "== 5/5  install to $DEST"
    mkdir -p "$DEST" /home/rbd/Motiur/Gallery
    install -m 755 "$BIN" "$DEST/ui-slint"
    echo "Installed $DEST/ui-slint"
    echo "Run it:  graphics mode (desktop or cage):  $DEST/ui-slint"
    echo "         console mode (no desktop)        :  SLINT_BACKEND=linuxkms $DEST/ui-slint   (from tty, user must be in groups video,input,render)"
fi
