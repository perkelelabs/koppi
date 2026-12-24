#!/bin/bash
# Brings the web version of pytty to a peti, and to the tailnet: deploy.sh <build> [<peti>] [<substrate>]
# <build> is the folder that `just web build` of pytty makes (bin and share). Run it again after
# each build.
set -euo pipefail
cd "$(dirname "$0")"
build=${1:?the folder with the build}
peti=${2:-main}
host=${3:?}
ssh -o BatchMode=yes "$host" 'mkdir -p ~/.local/lib/pytty-web.new'
rsync -a --delete "$build/" "$host:.local/lib/pytty-web.new/"
rsync -a pytty-web.service "$host:.config/peti/"
ssh -o BatchMode=yes "$host" PETI="peti-$peti" bash -s <<'S'
set -euo pipefail
grep -qs "^PETI_OWNER=." ~/.config/peti/hub.env || { echo "no PETI_OWNER in ~/.config/peti/hub.env on this host (docs/guide.md, step 4)"; exit 1; }
cd ~/.local/lib
rm -rf pytty-web.old
if [ -d pytty-web ]; then mv pytty-web pytty-web.old; fi
mv pytty-web.new pytty-web
podman exec "$PETI" cp "$HOME/.config/peti/pytty-web.service" /etc/systemd/user/pytty-web.service
in_peti() { podman exec -u "$(id -un)" -e XDG_RUNTIME_DIR="/run/user/$(id -u)" "$PETI" "$@"; }
in_peti systemctl --user daemon-reload
podman exec "$PETI" systemctl --global enable -q pytty-web.service
in_peti systemctl --user restart pytty-web
sleep 1
in_peti systemctl --user is-active pytty-web
# The page, and the ports for links to servers of the peti.
serve() { sudo tailscale serve --bg --https="$1" "http://127.0.0.1:$2" >/dev/null; }
# Without HTTPS in the tailnet, the first one prints a link to turn it on.
sudo tailscale serve --bg --https=443 http://127.0.0.1:8790
for port in 9001 9002 9003 9004 9005 9006 9007 9008; do serve "$port" "$port"; done
S
