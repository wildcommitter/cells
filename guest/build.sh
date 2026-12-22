#!/usr/bin/env bash
# Build a template image: guest/build.sh TEMPLATE OUTPUT_DIR
# Rootless. Needs mkosi, podman, e2fsprogs, and dnf5 and rpm or apt and dpkg for the template's distribution.
set -euo pipefail
here=$(dirname "$(realpath "$0")"); out=$(realpath -m "$2"); mkdir -p "$out" "$out/cache"
cd "$here/mkosi/$1"
extra=()
# Network qubes run nothing but the network; sys-usb runs the agent, to lend devices.
if [[ $1 != sys-net && $1 != sys-firewall ]]; then
  # Programs we build ourselves, for the template's distribution: glibc must match.
  distro=fedora; grep -qx 'Distribution=debian' mkosi.conf && distro=debian
  file=Containerfile; [ $distro = fedora ] || file=Containerfile.$distro
  podman build -q -t "localhost/cells-guest-$distro" -f "$here/$file" "$here/.." > /dev/null
  rm -rf "$out/programs"; mkdir -p "$out/programs"
  c=$(podman create "localhost/cells-guest-$distro" /none); trap 'podman rm "$c" > /dev/null' EXIT
  podman export "$c" | tar x -C "$out/programs" usr
  extra=(--extra-tree="$out/programs")
fi
mkosi --output-directory="$out" --cache-directory="$out/cache" --workspace-directory="$out" "${extra[@]}" -f build
