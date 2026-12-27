#!/usr/bin/env bash
# Checks a lab host that also has another purpose. The arguments are the names of the systemd
# services that must be active. Run it after each change and each reboot. It changes nothing.
set -euo pipefail

healthy=1

failed=$(systemctl --failed --no-legend --plain)
if [[ -n $failed ]]; then
  echo "failed units:" >&2
  echo "$failed" >&2
  healthy=0
fi
for service in "$@"; do
  if ! systemctl is-active --quiet "$service"; then
    echo "$service is not active" >&2
    healthy=0
  fi
done
((healthy == 1)) || exit 1

available_mib=$(awk '/^MemAvailable:/ { print int($2 / 1024) }' /proc/meminfo)
free_gib=$(df --output=avail -BG / | tail -1 | tr -dc 0-9)
echo "healthy: ${available_mib} MiB of memory available, ${free_gib} GiB of disk free, load $(cut -d' ' -f1-3 /proc/loadavg)"
