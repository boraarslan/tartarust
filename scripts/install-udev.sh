#!/usr/bin/env bash
# Install the tartarust udev rule so the Tartarus Pro input/hidraw nodes
# and /dev/uinput are accessible without root. Run with sudo:
#
#   sudo scripts/install-udev.sh
#
# After this finishes the daemon can run as your normal user. No re-login is
# needed: the rule gives the nodes to the user at the screen.
set -euo pipefail

RULE_NAME="70-tartarust.rules"
# Its number was too high for the access of the logged-in user.
OLD_RULE_NAME="99-tartarust.rules"
DEST_DIR="/etc/udev/rules.d"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SRC_RULE="${SCRIPT_DIR}/../docs/packaging/${RULE_NAME}"

if [[ "${EUID}" -ne 0 ]]; then
    echo "error: must run as root (use: sudo $0)" >&2
    exit 1
fi

if [[ ! -f "${SRC_RULE}" ]]; then
    echo "error: rule file not found at ${SRC_RULE}" >&2
    exit 1
fi

echo "==> Ensuring the uinput kernel module is loaded now and at boot"
modprobe uinput || echo "    (modprobe uinput failed — it may be built into the kernel; continuing)"
echo uinput > /etc/modules-load.d/uinput.conf

echo "==> Installing ${RULE_NAME} to ${DEST_DIR}"
install -m 0644 "${SRC_RULE}" "${DEST_DIR}/${RULE_NAME}"
rm -f -- "${DEST_DIR}/${OLD_RULE_NAME}"

echo "==> Reloading udev rules and re-triggering matching devices"
udevadm control --reload
udevadm trigger --subsystem-match=input --subsystem-match=hidraw --subsystem-match=misc

echo
echo "Done. The Tartarus Pro, the Naga V3 Pro (not its pointer), the Mouse Dock Pro and"
echo "/dev/uinput should now be accessible to your user."
