#!/usr/bin/env bash
# `ssh <this computer>` in a koppi, without an open port and without a rule in the tailnet:
#   way-home/setup.sh <koppi> <ssh-host of its substrate>
# This computer keeps a connection to the substrate, and gives it a socket that leads to an sshd of the user here.
# It takes one key only, which is made in the koppi. Can run again. To end it:
#   systemctl --user disable --now koppi-way-home.service koppi-way-home-ssh.socket
set -euo pipefail
cd "$(dirname "$0")"
koppi=${1:?usage: way-home/setup.sh <koppi> <ssh-host>} host=${2:?usage: way-home/setup.sh <koppi> <ssh-host>}
name=$(hostname -s) own=~/.config/koppi/way-home units=~/.config/systemd/user

mkdir -p "$units" && mkdir -p -m 700 "$own"
[ -e "$own/host_key" ] || ssh-keygen -q -t ed25519 -N '' -C "$name" -f "$own/host_key"
remote_home=$(ssh -o BatchMode=yes "$host" 'echo $HOME')
printf 'HOST=%s\nREMOTE_HOME=%s\n' "$host" "$remote_home" > "$own/host"
cat > "$own/sshd_config" <<END
HostKey $own/host_key
AuthorizedKeysFile $own/authorized_keys
AllowUsers $USER
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
# An sshd of a user cannot ask PAM.
UsePAM no
PidFile none
PrintMotd no
Subsystem sftp internal-sftp
SetEnv XDG_RUNTIME_DIR=/run/user/$UID DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/$UID/bus PATH=$HOME/.local/bin:/usr/local/bin:/usr/bin
END

# The private key stays in the koppi. Its config has this computer under its name.
key=$(koppi run "$koppi" -- bash -c '
  set -e; name=$1 user=$2 host_key=$3
  mkdir -p -m 700 ~/.ssh ~/.ssh/config.d
  [ -e ~/.ssh/way-home ] || ssh-keygen -q -t ed25519 -N "" -C "way-home" -f ~/.ssh/way-home
  echo "way-home-$name $host_key" > ~/.ssh/way-home.known_hosts
  touch ~/.ssh/config
  grep -q "^Include ~/.ssh/config.d/" ~/.ssh/config || sed -i "1i Include ~/.ssh/config.d/*.conf" ~/.ssh/config
  # Not nc: the AppArmor profile that Ubuntu has for it does not let it open the socket in a koppi.
  cat > ~/.ssh/way-home.py <<END
import os, socket, sys, threading
way = socket.socket(socket.AF_UNIX)
try:
    way.connect(sys.argv[1])
except OSError as e:
    sys.exit(f"the other computer has no connection to here now: {e}")
def out():
    while data := os.read(0, 65536):
        way.sendall(data)
    way.shutdown(socket.SHUT_WR)
threading.Thread(target=out, daemon=True).start()
while data := way.recv(65536):
    os.write(1, data)
END
  cat > ~/.ssh/config.d/"$name".conf <<END
# Made by way-home/setup.sh of koppi: through the connection that $name keeps open.
Host $name
  User $user
  ProxyCommand python3 -I ~/.ssh/way-home.py ~/.local/state/koppi/home/ssh.sock
  HostKeyAlias way-home-$name
  UserKnownHostsFile ~/.ssh/way-home.known_hosts
  StrictHostKeyChecking yes
  IdentityFile ~/.ssh/way-home
  IdentitiesOnly yes
END
  cat ~/.ssh/way-home.pub' - "$name" "$USER" "$(cut -d' ' -f1,2 "$own/host_key.pub")")
[[ $key == 'ssh-ed25519 '* ]] || { echo "the koppi gave no key" >&2; exit 1; }
(umask 077 && echo "$key" > "$own/authorized_keys")
/usr/sbin/sshd -t -f "$own/sshd_config"

cp koppi-way-home.service koppi-way-home-ssh.socket koppi-way-home-ssh@.service "$units/"
systemctl --user daemon-reload
systemctl --user enable --now koppi-way-home-ssh.socket
systemctl --user enable koppi-way-home.service && systemctl --user restart koppi-way-home.service
