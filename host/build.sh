#!/usr/bin/env bash
# Build the host image: guest kernels, all templates, then the image itself.   host/build.sh OUT_DIR [TAG]
# Rootless. Needs nix, podman, zstd, mkosi and its package tools (see guest/build.sh).
set -euo pipefail
root=$(dirname "$(realpath "$0")")/..; out=$(realpath -m "$1"); tag=${2:-localhost/cells-host:dev}
guests=$out/guests; mkdir -p "$guests/kernels" "$guests/templates"; rm -rf "$guests/apps"; mkdir -p "$guests/apps"
for k in app:guest-kernel nested:guest-kernel-nested net:guest-kernel-net firewall:guest-kernel-firewall usb:guest-kernel-usb; do
  path=$(nix build "$root#${k#*:}" --no-link --print-out-paths)
  install -m644 "$path/bzImage" "$guests/kernels/${k%%:*}"
done
for t in fedora-minimal fedora-work fedora-dvm debian-minimal sys-net sys-firewall sys-usb sys-bridge; do
  [ -n "${SKIP_TEMPLATES:-}" ] || "$root/guest/build.sh" "$t" "$out/tpl-$t"
  zstd -q -T0 -10 -f "$out/tpl-$t/$t.raw" -o "$guests/templates/$t.raw.zst"
  # The template's programs, for the launcher (guest/mkosi/app/mkosi.finalize). Network qubes have none.
  [ ! -d "$out/tpl-$t/$t.apps" ] || cp -r "$out/tpl-$t/$t.apps" "$guests/apps/$t"
done
podman build -t "$tag" --build-context guests="$guests" -f "$root/host/Containerfile" "$root"
