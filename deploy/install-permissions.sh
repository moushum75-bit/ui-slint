#!/usr/bin/env bash
# Run ONCE on the Pi, from the ui-slint folder:   sudo ./deploy/install-permissions.sh
# Gives the kiosk user (default rbd) the few rights the drawer buttons need:
#   Date & time (timedatectl), Shutdown (power off / reboot), USB export (mount),
#   Wi-Fi (forget / add networks).
set -euo pipefail
[ "$(id -u)" = 0 ] || { echo "Run it with sudo:  sudo ./deploy/install-permissions.sh"; exit 1; }
HERE="$(cd "$(dirname "$0")" && pwd)"
KIOSK="${1:-rbd}"
id "$KIOSK" >/dev/null 2>&1 || { echo "User '$KIOSK' does not exist. Usage: sudo $0 [user]"; exit 1; }

echo "1/5 sudoers (checked with visudo before it is installed)"
tmp="$(mktemp)"
sed "s/^rbd /$KIOSK /" "$HERE/freqmon-sudoers" > "$tmp"
visudo -cf "$tmp"
install -m 440 "$tmp" /etc/sudoers.d/freqmon
rm -f "$tmp"

echo "2/5 polkit rules"
if [ -d /etc/polkit-1/rules.d ]; then
    sed "s/\"rbd\"/\"$KIOSK\"/" "$HERE/50-freqmon.rules" > /etc/polkit-1/rules.d/50-freqmon.rules
    chmod 644 /etc/polkit-1/rules.d/50-freqmon.rules
    systemctl restart polkit 2>/dev/null || true
else
    echo "   (polkit not installed: sudo apt install polkitd - USB export and Wi-Fi forget need it)"
fi

echo "3/5 (nothing to do)"

echo "4/5 groups"
for g in video input render netdev plugdev dialout audio gpio; do
    getent group "$g" >/dev/null && usermod -aG "$g" "$KIOSK" && echo "   $KIOSK is in $g"
done

echo "5/5 packages that are missing (USB export, Wi-Fi)"
missing=""
command -v udisksctl >/dev/null || missing="$missing udisks2"
command -v nmcli >/dev/null || missing="$missing network-manager"
[ -z "$missing" ] || echo "   install with:  sudo apt install$missing"

echo "Done. Log out and in again (or reboot) so the new groups apply."
