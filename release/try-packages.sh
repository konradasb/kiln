#!/usr/bin/env bash
# Installs the packages of a release on several distributions, in containers, and
# removes them again. Fails if a file is missing or left behind.
#
#   try-packages.sh RELEASE [PREVIOUS]
#
# RELEASE is a directory with the files of a release that is not published yet.
# PREVIOUS is one with those of an earlier release, which the packages then upgrade. The
# containers have no network, so the packages work without anything else. CONTAINERS
# is the program that runs them, docker by default.
set -euo pipefail

release=$(realpath "${1:?usage: try-packages.sh RELEASE [PREVIOUS]}")
volumes=(--volume "$release:/release:ro")
[[ -z ${2:-} ]] || volumes+=(--volume "$(realpath "$2"):/previous:ro")
containers=${CONTAINERS:-docker}
here=$(cd "$(dirname "$0")" && pwd)

logs=$(mktemp -d)
trap 'rm -rf "$logs"' EXIT

# Runs a script of packages/ in a new container of an image, which is pulled if needed.
try() {
  local script=$1 image=$2 log
  log=$logs/${image//\//-}
  if "$containers" run --rm --network none "${volumes[@]}" \
    --volume "$here/packages:/packages:ro" "$image" bash "/packages/$script" >"$log" 2>&1; then
    echo "$image: ok"
  else
    printf '%s: FAILED\n%s\n' "$image" "$(cat "$log")"
    return 1
  fi
}

running=()
try try-formula.sh ghcr.io/homebrew/brew &
running+=($!)
for image in debian:12 debian:13 ubuntu:24.04 ubuntu:26.04 fedora:43 almalinux:9; do
  try try-package.sh "docker.io/library/$image" &
  running+=($!)
done
failed=0
for process in "${running[@]}"; do
  wait "$process" || failed=1
done
exit "$failed"
