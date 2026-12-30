#!/usr/bin/env bash
# Writes the Homebrew formula kiln.rb, which installs the archives of both architectures on Linux,
# and the archive for macOS.
#
#   ./formula.sh KILN OUT
#
# KILN is a kiln that this machine can run, and OUT has the archives. The script writes no formula
# if one of the archives is missing.
set -euo pipefail

usage='usage: formula.sh KILN OUT'
kiln=${1:?$usage}
out=${2:?$usage}
here=$(cd "$(dirname "$0")" && pwd)

for archive in x86_64 aarch64 macos-aarch64; do
  if [[ ! -e $out/kiln-$archive.tar.gz ]]; then
    echo "no Homebrew formula: it needs kiln-$archive.tar.gz" >&2
    exit
  fi
done
checksum() {
  sha256sum "$out/kiln-$1.tar.gz" | cut -d ' ' -f 1
}
version=$("$kiln" --version | cut -d ' ' -f 2)
sed "1d; s/@VERSION@/$version/g; s/@SHA256_X86_64@/$(checksum x86_64)/
  s/@SHA256_AARCH64@/$(checksum aarch64)/
  s/@SHA256_MACOS@/$(checksum macos-aarch64)/" "$here/packages/kiln.rb" >"$out/kiln.rb"
