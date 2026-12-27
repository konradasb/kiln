#!/usr/bin/env bash
# Builds the packages for one architecture:
#
#   kiln-ARCH.deb, kiln-ARCH.rpm              kiln, its manual pages and completions, and the
#                                             kernel and the agent for container images
#   kiln-agent-ARCH.deb, kiln-agent-ARCH.rpm  kiln-agent, for the images of guests
#
#   ./packages.sh x86_64|aarch64 PARTS KILN OUT
#
# PARTS is the directory that pack.sh describes. KILN is a kiln of the same version that this
# machine can run. It writes the manual pages and completions, which do not depend on the
# architecture. The same parts result in the same packages.
set -euo pipefail

usage='usage: packages.sh x86_64|aarch64 PARTS KILN OUT'
architecture=${1:?$usage}
export LICENCES=${2:?$usage}
export PARTS=$LICENCES/$architecture
kiln=${3:?$usage}
out=${4:?$usage}
HERE=$(cd "$(dirname "$0")" && pwd)
export HERE
export SOURCE_DATE_EPOCH=0

WORK=$(mktemp -d)
export WORK
trap 'rm -rf "$WORK"' EXIT

# The names of Debian. nfpm knows those of rpm for them.
case $architecture in
  x86_64) ARCHITECTURE=amd64 ;;
  aarch64) ARCHITECTURE=arm64 ;;
  *) echo "$usage" >&2 && exit 2 ;;
esac
export ARCHITECTURE

VERSION=$("$kiln" --version | cut -d ' ' -f 2)
export VERSION
"$kiln" man-pages "$WORK/man"
gzip -9n "$WORK/man/"*
mkdir "$WORK/completions"
for shell in bash zsh fish; do
  "$kiln" completion "$shell" >"$WORK/completions/$shell"
done
cat "$LICENCES/NOTICE" - "$LICENCES/LICENSE" >"$WORK/copyright" <<<$'\n'
cat "$HERE/kernel/README" - "$HERE/kernel/COPYING" >"$WORK/kernel-copyright" <<<$'\n'
find "$WORK" -exec touch --date=@0 {} +

for package in kiln kiln-agent; do
  # nfpm replaces variables only in some fields.
  envsubst <"$HERE/packages/$package.yaml" >"$WORK/$package.yaml"
  for format in deb rpm; do
    nfpm package --config "$WORK/$package.yaml" --packager "$format" \
      --target "$out/$package-$architecture.$format"
  done
done
