#!/usr/bin/env bash
# Two-way sync of ~/dev and of the conversations between this computer and a substrate:
#   sync/setup.sh <ssh-host>
# osmosis does the sync: install it on both first (~/dev/perkelelabs/osmosis: scripts/install.sh there,
# scripts/install-sync.sh here). This adds what it does not know: the databases of agy, old projects
# that are used again, and the move of a pytty tab. Can run again.
set -euo pipefail
cd "$(dirname "$0")"
host=${1:?usage: sync/setup.sh <ssh-host>}
files=(koppi-sync koppi-sync.service koppi-sync.timer koppi-sync-agy.service koppi-sync-agy.path)
install='set -e; mkdir -p ~/.local/bin ~/.config/systemd/user; cd ~/.config/systemd/user
  tar -x; mv koppi-sync ~/.local/bin/; systemctl --user daemon-reload
  systemctl --user enable --now koppi-sync.timer koppi-sync-agy.path'
tar -c "${files[@]}" | bash -c "$install"
tar -c "${files[@]}" | ssh -o BatchMode=yes "$host" "$install"
