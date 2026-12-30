#!/usr/bin/env bash
# Packs kiln-macos-aarch64.tar.gz, with kiln for a Mac with Apple silicon.
#
#   ./macos-archive.sh PARTS OUT
#
# PARTS is the directory that pack.sh describes.
set -euo pipefail

usage='usage: macos-archive.sh PARTS OUT'
parts=${1:?$usage}
out=${2:?$usage}

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/kiln"
install -m 755 "$parts/macos-aarch64/kiln" "$work/kiln/"
install -m 644 "$parts/LICENSE" "$parts/NOTICE" "$work/kiln/"

# The archive contains nothing of this machine.
tar --create --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
  --directory "$work" kiln | gzip -9n >"$out/kiln-macos-aarch64.tar.gz"
