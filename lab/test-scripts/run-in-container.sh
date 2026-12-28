#!/usr/bin/env bash
# Runs a static Linux test binary in a container, for example on macOS.
#
#   run-in-container.sh BINARY [ARGUMENT]...
#
# This is the `-exec` program of `go test`, which starts it in the directory of the package, and the
# runner of Cargo for the reference of the commands. The container has read-only access to the
# repository, because tests read other files in it.
set -euo pipefail

binary=${1:?usage: run-in-container.sh BINARY [ARGUMENT]...}
shift

# If the VM of Docker Desktop has stopped, `docker` waits forever instead of failing.
docker version >/dev/null &
probe=$!
for ((attempt = 0; attempt < 300; attempt++)); do
  kill -0 "$probe" 2>/dev/null || break
  sleep 0.1
done
if kill "$probe" 2>/dev/null; then
  echo "Docker does not respond: restart it" >&2
  exit 1
fi
wait "$probe"

root=$(cd "$(dirname "$0")/../.." && pwd)
# Docker accepts only absolute paths. Cargo passes a relative one.
directory=$(cd "$(dirname "$binary")" && pwd)
exec docker run --rm --volume "$root:$root:ro" --volume "$directory:/tests:ro" \
  --workdir "$PWD" alpine:3 "/tests/$(basename "$binary")" "$@"
