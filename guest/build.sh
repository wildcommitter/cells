#!/usr/bin/env bash
# Build a template image: guest/build.sh TEMPLATE OUTPUT_DIR   (rootless; needs mkosi, dnf5, rpm, e2fsprogs, podman)
set -euo pipefail
here=$(dirname "$(realpath "$0")"); out=$(realpath -m "$2"); mkdir -p "$out" "$out/cache" "$out/proxy"
podman build -q -t localhost/cells-guest-proxy "$here/proxy" > /dev/null
c=$(podman create localhost/cells-guest-proxy /none); trap 'podman rm "$c" > /dev/null' EXIT
podman export "$c" | tar x -C "$out/proxy" usr
cd "$here/mkosi/$1"
mkosi --output-directory="$out" --cache-directory="$out/cache" --workspace-directory="$out" --extra-tree="$out/proxy" -f build
