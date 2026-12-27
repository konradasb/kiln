#!/usr/bin/env bash
# Prepares a Debian lab host for the tests and benchmarks of Kiln. Run it as root on the host. It
# can run repeatedly, modifies no existing file, and starts or enables no service. The arguments are
# the names of additional packages.
set -euo pipefail

# The network benchmarks use iperf3, and perf profiles the VMMs.
packages=(iperf3 linux-perf "$@")

# Debian starts the services of a package during its installation. This policy prevents that for
# this installation only. An existing policy is not changed.
policy=/usr/sbin/policy-rc.d
if [[ -e $policy ]]; then
  echo "$policy already exists; no packages were installed" >&2
  exit 1
fi
trap 'rm -f "$policy"' EXIT
printf '#!/bin/sh\nexit 101\n' >"$policy"
chmod 755 "$policy"

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends --no-upgrade "${packages[@]}" >/dev/null

# The directory for Kiln's binaries, guest images and results.
install -d -m 755 /var/lib/kiln-lab

systemctl is-enabled iperf3.service 2>/dev/null | grep -qx enabled \
  && { echo "iperf3.service is enabled; it must not be" >&2; exit 1; }
echo "prepared $(hostname): $(dpkg-query -W -f '${Package} ${Version}; ' "${packages[@]}")"
