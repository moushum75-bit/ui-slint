#!/usr/bin/env bash
# Build for the Pi 3 B+ (64-bit Raspberry Pi OS) on a faster PC and copy the result to the Pi.
#   PI=rbd@192.168.1.50 ./scripts/build-cross.sh
# Needs on the PC: rustup, clang, lld, rsync, ssh access to the Pi.
set -euo pipefail
cd "$(dirname "$0")/.."

PI="${PI:?set PI=rbd@<ip of the Pi>}"
SYSROOT="${SYSROOT:-$HOME/pi-sysroot}"
TARGET=aarch64-unknown-linux-gnu

echo "== sysroot: copy the Pi's libraries and headers to $SYSROOT (needs the -dev packages on the Pi, see build-on-pi.sh step 1)"
mkdir -p "$SYSROOT"
rsync -a --delete --rsync-path="sudo rsync" -e ssh \
    "$PI":/lib "$PI":/usr/include "$PI":/usr/lib "$PI":/usr/share/pkgconfig "$SYSROOT"/ 2>/dev/null || \
rsync -a --rsync-path="sudo rsync" -e ssh "$PI":/usr/include "$PI":/usr/lib "$SYSROOT"/usr/ 

rustup target add "$TARGET"
sed "s|/home/jetex/pi-sysroot|$SYSROOT|g" cross/config.toml > cross/config.generated.toml

cargo build --profile pi --features pi --target "$TARGET" --config cross/config.generated.toml

BIN="target/$TARGET/pi/ui-slint"
ls -l "$BIN"
ssh "$PI" 'mkdir -p /home/rbd/Motiur/freqmon-ui /home/rbd/Motiur/Gallery'
scp "$BIN" "$PI":/home/rbd/Motiur/freqmon-ui/ui-slint
echo "Copied to $PI:/home/rbd/Motiur/freqmon-ui/ui-slint"
