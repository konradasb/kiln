#!/usr/bin/env bash
# Packs kiln-macos-aarch64.tar.gz: kiln for a Mac with Apple silicon, and the guest agent and the
# kernel for container images, which are those of aarch64 Linux.
#
#   ./macos-archive.sh PARTS OUT
#
# PARTS is the directory that pack.sh describes.
set -euo pipefail

usage='usage: macos-archive.sh PARTS OUT'
parts=${1:?$usage}
out=${2:?$usage}
guest=$parts/aarch64
here=$(cd "$(dirname "$0")" && pwd)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/kiln/kernel"
install -m 755 "$parts/macos-aarch64/kiln" "$work/kiln/"
install -m 755 "$guest/kiln-agent" "$work/kiln/"
install -m 644 "$parts/LICENSE" "$parts/NOTICE" "$guest/vmlinux" "$work/kiln/"
install -m 644 "$here/kernel/README" "$here/kernel/COPYING" "$guest/config" "$work/kiln/kernel/"

# The archive contains nothing of this machine.
tar --create --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
  --directory "$work" kiln | gzip -9n >"$out/kiln-macos-aarch64.tar.gz"
