#!/usr/bin/env bash
# Lets the koppis of one user start virtual machines (docs/isolation.md). Run it on the host, not in a koppi:
#   sudo substrate/kvm.sh [<user>]
# Rootless podman does not carry the group `kvm` into a container, so the device belongs to the user.
# Undo: rm /etc/udev/rules.d/70-koppi-kvm.rules, then the two udevadm lines.
set -euo pipefail
user=${1:-${SUDO_USER:-}}
[[ $EUID == 0 ]] || { echo "run it with sudo" >&2; exit 1; }
[[ ! -e /run/.containerenv ]] || { echo "this is a container: run it on the host" >&2; exit 1; }
[[ -n $user && $user != root ]] && id -u "$user" >/dev/null || { echo "which user? $0 <user>" >&2; exit 1; }
[[ -e /dev/kvm ]] || { echo "this host has no /dev/kvm: turn on (nested) virtualization" >&2; exit 1; }
echo "KERNEL==\"kvm\", OWNER=\"$user\"" > /etc/udev/rules.d/70-koppi-kvm.rules
udevadm control --reload
udevadm trigger --action=change --settle /dev/kvm
ls -l /dev/kvm
[[ $(stat -c %U /dev/kvm) == "$user" ]] || { echo "the owner did not change" >&2; exit 1; }
