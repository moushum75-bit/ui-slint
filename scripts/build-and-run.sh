#!/usr/bin/env bash
# Build the Slint Frequency Analyzer for Raspberry Pi 3 B+ (64-bit), install it,
# then launch it in the current graphical session.
set -euo pipefail
cd "$(dirname "$0")/.."

./scripts/build-on-pi.sh
BIN="/home/rbd/Motiur/freqmon-ui/ui-slint"

if [ ! -x "$BIN" ]; then
    echo "ERROR: executable was not installed at $BIN" >&2
    exit 1
fi

exec "$BIN"
