#!/usr/bin/bash
# Allow KVM guests to use VMX/SVM. secureblue boots with nested=0, a
# module-wide switch, so per-qube opt-in is impossible until it is lifted.
# cells must hide the vmx/svm CPU flag from every qube without `nested = true`.
#
# Edited in place: secureblue's audit and karg tool read their defaults from
# this same file. Fails the build if upstream changes the lines.
set -euo pipefail
file=${1:-/usr/lib/bootc/kargs.d/10-secureblue.toml}
for module in kvm-intel kvm-amd; do
  grep -qx "  \"$module.nested=0\"," "$file" || { echo "$module.nested=0 not found in $file" >&2; exit 1; }
  sed -i "s/^  \"$module\.nested=0\",\$/  \"$module.nested=1\",/" "$file"
done
