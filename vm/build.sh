#!/usr/bin/env bash
# Builds what `koppi box --vm` needs, in a container: libkrun with its first process, the kernel for the
# machine, and koppi-vm. They go to ~/.local/share/koppi/vm. Takes about two minutes.
set -euo pipefail
cd "$(dirname "$0")"
krun=04d1f05   # v2.0.0
kernel=v6.1.1  # of libkrunfw, with the sha256 of its archive for each processor
to=${1:-$HOME/.local/share/koppi/vm}
new=$to.new
rm -rf "$new"; mkdir -p "$new"
podman run --rm --security-opt label=disable -v "$PWD:/vm:ro" -v "$new:/out" \
  -v koppi-krun-cargo:/usr/local/cargo/registry -e "krun=$krun" -e "kernel=$kernel" \
  docker.io/library/rust:1-bookworm bash -euc '
    arch=$(uname -m)
    case $arch in
      x86_64) sum=bbe49a97488feeda3fbec9fed5cac2193ee022e352ab2745f709ed64d5d622db ;;
      *) echo "no kernel is known for $arch yet" >&2; exit 1 ;;
    esac
    apt-get update -qq >/dev/null
    apt-get install -qq -y musl-tools clang lld libclang-dev pkg-config >/dev/null 2>&1
    rustup -q component add rustfmt >/dev/null 2>&1
    rustup -q target add "$arch-unknown-linux-musl"
    git clone -q https://github.com/containers/libkrun /tmp/krun
    cd /tmp/krun; git checkout -q "$krun"
    make >/tmp/make.log 2>&1 || { tail -n 40 /tmp/make.log; exit 1; }
    make PREFIX=/tmp/krun-out install >/dev/null 2>&1
    curl -fsSL -o /tmp/fw.tgz "https://github.com/containers/libkrunfw/releases/download/$kernel/libkrunfw-$arch.tgz"
    echo "$sum  /tmp/fw.tgz" | sha256sum -c --quiet
    mkdir /tmp/fw; tar xzf /tmp/fw.tgz -C /tmp/fw
    lib=/tmp/krun-out/lib/$arch-linux-gnu
    cp -L "$lib/libkrun.so.2" "$lib/libkrun_init.so.0" "/tmp/fw/lib/$arch-linux-gnu/libkrunfw.so.6" /out/
    cc -O2 -Wall -Wno-address -Werror -o /out/koppi-vm /vm/koppi-vm.c -I/tmp/krun-out/include \
      -L"$lib" -lkrun -lkrun_init -Wl,-rpath,"\$ORIGIN" -Wl,--disable-new-dtags
    strip /out/koppi-vm'
rm -rf "$to"; mv "$new" "$to"; ls -l "$to"
