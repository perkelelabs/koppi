#!/bin/bash
# Makes a thin VM for koppis on a Proxmox host. Fill in user-data.yaml, then from this computer:
#   scp substrate/user-data.yaml root@<host>:/var/lib/vz/snippets/koppi-user.yaml
#   ssh root@<host> 'IP=10.0.0.90/24 GATEWAY=10.0.0.1 bash -s' < substrate/create-proxmox.sh
# Settings: ID, NAME, IP and GATEWAY (without them: DHCP), BRIDGE, STORAGE, CORES, MEMORY (MB), DISK.
set -euo pipefail
ID=${ID:-9600}
NAME=${NAME:-koppi-host}
STORAGE=${STORAGE:-local-zfs}
network=ip=dhcp
if [[ -n ${IP:-} ]]; then network="ip=$IP,gw=${GATEWAY:?}"; fi
IMG=/var/lib/vz/template/iso/koppi-ubuntu-26.04-cloudimg-amd64.img
URL=https://cloud-images.ubuntu.com/releases/26.04/release
if [[ -e /etc/pve/qemu-server/$ID.conf ]]; then echo "VM $ID exists already"; exit 1; fi
if [[ ! -s $IMG ]]; then
  curl -fsSL -o "$IMG.part" "$URL/ubuntu-26.04-server-cloudimg-amd64.img"
  want=$(curl -fsSL "$URL/SHA256SUMS" | awk '/ubuntu-26.04-server-cloudimg-amd64.img$/{print $1}')
  echo "$want  $IMG.part" | sha256sum -c -
  mv "$IMG.part" "$IMG"
fi
qm create "$ID" --name "$NAME" --machine q35 --ostype l26 --cpu host --cores "${CORES:-8}" \
  --memory "${MEMORY:-16384}" --balloon 0 --agent enabled=1 --onboot 1 --serial0 socket --vga serial0 \
  --scsihw virtio-scsi-single --net0 "virtio,bridge=${BRIDGE:-vmbr0}" \
  --ipconfig0 "$network" --nameserver "1.1.1.1 9.9.9.9" \
  --cicustom user=local:snippets/koppi-user.yaml
qm set "$ID" --scsi0 "$STORAGE:0,import-from=$IMG,discard=on,iothread=1,ssd=1" \
  --ide2 "$STORAGE:cloudinit" --boot order=scsi0
qm disk resize "$ID" scsi0 "${DISK:-160G}"
qm start "$ID"
