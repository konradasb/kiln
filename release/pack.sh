#!/usr/bin/env bash
# Packs the files of a release:
#
#   kiln-ARCH.tar.gz           kiln and kiln-agent, both static, and a kernel for container images
#   kiln-macos-aarch64.tar.gz  the same for a Mac with Apple silicon
#   kiln-guest-ARCH.tar.gz     a small Linux guest: a kernel and a root file system
#   kiln-kernel-source.tar     the source of that kernel, with the patches and the build scripts
#   the packages               deb and rpm for each architecture, and the Homebrew formula
#   SHA256SUMS                 the checksums of these files, and of all others in OUT
#
#   ./pack.sh PARTS OUT
#
# PARTS has the file LICENSE, the file NOTICE and one directory for each architecture, x86_64 or
# aarch64, with kiln, kiln-agent, vmlinux and config. The directory macos-aarch64 with kiln is
# optional and requires aarch64. The directory kiln-kernel-source is optional too. The script runs in
# the container of the Dockerfile in this directory. The same parts result in the same files, as
# long as Alpine has the same packages.
set -euo pipefail

usage='usage: pack.sh PARTS OUT'
parts=${1:?$usage}
out=${2:?$usage}
here=$(cd "$(dirname "$0")" && pwd)

"$here/check-parts.sh" "$parts"

# The packages contain manual pages and completions, which only kiln itself can write.
native=$parts/$(uname -m)/kiln
running=()
for architecture in x86_64 aarch64; do
  [[ -d $parts/$architecture ]] || continue
  "$here/archives.sh" "$architecture" "$parts" "$out" &
  running+=($!)
  if [[ -x $native ]]; then
    "$here/packages.sh" "$architecture" "$parts" "$native" "$out" &
    running+=($!)
  fi
done
if [[ -d $parts/macos-aarch64 ]]; then
  "$here/macos-archive.sh" "$parts" "$out" &
  running+=($!)
fi
if [[ -d $parts/kiln-kernel-source ]]; then
  # The largest file inside is already compressed.
  tar --create --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode=u+w,go=rX \
    --directory "$parts" --file "$out/kiln-kernel-source.tar" kiln-kernel-source &
  running+=($!)
fi
for process in "${running[@]}"; do
  wait "$process"
done

cd "$out"
if [[ -x $native ]]; then
  "$here/formula.sh" "$native" "$out"
else
  echo "no packages: kiln writes its manual pages, and PARTS has no kiln for $(uname -m)" >&2
fi
rm -f SHA256SUMS
sums=$(sha256sum -- *)
echo "$sums" >SHA256SUMS
