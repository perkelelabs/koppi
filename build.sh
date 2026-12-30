#!/usr/bin/env bash
# Builds, tests and installs koppi in a container: ./build.sh [check|install]
set -euo pipefail
cd "$(dirname "$0")"
# The first process of a container ignores Ctrl-C, so this ends it.
name=koppi-build-$$
trap 'podman rm -ft0 "$name" >/dev/null 2>&1; rm -f .koppi.new; echo "stopped" >&2; exit 130' INT TERM
run() {
  podman run --rm --name "$name" --security-opt label=disable -v "$PWD:/src" -w /src \
    -v koppi-cargo:/usr/local/cargo/registry -v koppi-target:/target \
    -e CARGO_TARGET_DIR=/target docker.io/library/rust:1-alpine sh -c "$1" &
  wait $!
}
case "${1:-check}" in
  check) podman run --rm --security-opt label=disable -v "$PWD:/src:ro" docker.io/library/python:3-alpine python3 -B /src/sync/test.py
         run 'rustup component add rustfmt clippy >/dev/null 2>&1; apk add -q musl-dev
              cargo fmt --check && cargo clippy -q --all-targets -- -D warnings && cargo test -q' ;;
  fmt) run 'rustup component add rustfmt >/dev/null 2>&1; cargo fmt' ;;
  install) echo "Building koppi in a container, about a minute" >&2
           run 'apk add musl-dev >&2 && cargo build --release >&2 && cat /target/release/koppi' > .koppi.new
           chmod 755 .koppi.new; mv .koppi.new ~/.local/bin/koppi
           echo "Installed ~/.local/bin/koppi" >&2 ;;
esac
