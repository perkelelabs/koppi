#!/usr/bin/env bash
# Two-way sync of ~/dev and of the conversations between this computer and a substrate:
#   sync/setup.sh start <ssh-host>    the first sync: this computer sends, the other one gets
#   sync/setup.sh finish <ssh-host>   when `peti-sync status` shows no files to get: from now on
#                                     both send. Projects that only the other side has come here.
# Needs the package syncthing here and there. This computer connects to the other one, over the
# tailnet, and opens no port itself.
set -euo pipefail
cd "$(dirname "$0")"
action=$1 host=$2
there() { ssh -n -o BatchMode=yes "$host" "$@"; }
address=$(there 'tailscale ip -4')
case $action in
start)
  for side in here there; do
    install='set -e; mkdir -p ~/.local/bin ~/.config/systemd/user; cd ~/.config/systemd/user
      tar -x; mv peti-sync ~/.local/bin/; systemctl --user daemon-reload
      # Git then compares size and time only. Inode numbers differ on each computer, and every
      # `git status` would write the index again and send it to the other side.
      git config --global core.checkStat minimal; git config --global core.trustctime false
      systemctl --user enable --now syncthing.service
      for _ in $(seq 40); do curl -s -m 2 http://127.0.0.1:8384/rest/noauth/health >/dev/null && exit 0; sleep 0.5; done; exit 1'
    if [[ $side == here ]]; then tar -c peti-sync peti-sync*.service peti-sync*.timer peti-sync*.path | bash -c "$install"
    else tar -c peti-sync peti-sync*.service peti-sync*.timer peti-sync*.path | ssh -o BatchMode=yes "$host" "$install"; fi
  done
  id='curl -s -H "X-API-Key: $(sed -n "s:.*<apikey>\(.*\)</apikey>.*:\1:p" ~/.local/state/syncthing/config.xml)" http://127.0.0.1:8384/rest/system/status | grep -o "\"myID\": *\"[^\"]*" | cut -d\" -f4'
  mine=$(bash -c "$id") theirs=$(there "$id")
  ~/.local/bin/peti-sync ignores  # "no scan" is fine here: Syncthing has no folders yet
  there '~/.local/bin/peti-sync ignores'
  ~/.local/bin/peti-sync agy-list > /tmp/peti-sync-agy-here
  there '~/.local/bin/peti-sync agy-list' > /tmp/peti-sync-agy-there
  ~/.local/bin/peti-sync agy-same < /tmp/peti-sync-agy-there
  ssh -o BatchMode=yes "$host" '~/.local/bin/peti-sync agy-same' < /tmp/peti-sync-agy-here
  # The projects that only the other side has stay out of the first sync.
  # Repositories, and whatever is directly in ~/dev: a new project need not be a repository.
  list='cd ~/dev; { find . -maxdepth 4 -name node_modules -prune -o -name .git -printf "%h\n"; find . -mindepth 1 -maxdepth 1 ! -name ".st*"; } | cut -c3- | LC_ALL=C sort -u'
  LC_ALL=C comm -13 <(bash -c "$list") <(there "$list") | while IFS= read -r p; do [[ -e ~/dev/$p ]] || printf '/%s\n' "$p"; done > /tmp/peti-sync-only-there
  echo "only on $host:"; cat /tmp/peti-sync-only-there
  ssh -o BatchMode=yes "$host" 'cat - ~/dev/.stignore > ~/dev/.stignore.new && mv ~/dev/.stignore.new ~/dev/.stignore' < /tmp/peti-sync-only-there
  there "~/.local/bin/peti-sync configure $mine - tcp://$address:22000 receiveonly"
  ~/.local/bin/peti-sync configure "$theirs" "tcp://$address:22000" tcp://127.0.0.1:22000 sendonly
  ;;
finish)
  # What the other side has and this one does not: kept in a tar file there, then removed.
  there '~/.local/bin/peti-sync revert'
  sleep 5
  for run in there 'bash -c'; do
    $run '~/.local/bin/peti-sync two-way && ~/.local/bin/peti-sync ignores; systemctl --user enable --now peti-sync.timer peti-sync-agy.path'
  done
  ;;
*) sed -n 2,8p "$0"; exit 2 ;;
esac
