#!/usr/bin/env bash
# Boots Linux distributions with their own kernel, and tests the features of Kiln that depend on the
# guest, two distributions at a time.
#
#   try-distributions.sh NAME...
#
# `cargo xtask distributions` creates the archives `distributions/NAME.tar.gz` and copies them to
# this machine. Each VM runs in a network namespace of its own, without a connection to other hosts.
# The directory `distribution-logs` receives the results and the console output of each guest.
#
# KILN_TEST_PROCESSORS overrides the CPUs for the VMs, which by default exclude CPU 0 for the
# services of the host. KILN_EXPECT_SECONDS overrides the time limit for each expected result.
set -euo pipefail

cd "${KILN_LAB_DIRECTORY:-/var/lib/kiln-lab}"
export KILN_TEST_PROCESSORS=${KILN_TEST_PROCESSORS:-1-3}
export KILN_EXPECT_SECONDS=${KILN_EXPECT_SECONDS:-30}
export PATH=$PWD/programs:$PATH
rm -rf distribution-logs
mkdir distribution-logs

# Prints one result.
report() {
  printf '%-13s %-14s %s\n' "$name" "$1" "$2"
}

# Repeats a command until its output is as expected, for at most KILN_EXPECT_SECONDS. A failure also
# ends the test, because the next features would fail too.
#
#   expect FEATURE OUTPUT COMMAND...
expect() {
  local feature=$1 expected=$2 output='' end=$((SECONDS + KILN_EXPECT_SECONDS))
  shift 2
  while ((SECONDS < end)); do
    output=$("$@" 2>&1) || true
    if [[ $output == "$expected" ]]; then
      report "$feature" ok
      return
    fi
    sleep 0.2
  done
  report "$feature" "FAILED: $output"
  return 1
}

# Runs a shell script in the guest of a VM.
in_guest() {
  timeout 20 kiln exec "$1" -- sh -c "$2"
}

# Changes the size of the VM, and runs a script in the guest.
in_resized_guest() {
  kiln resize web "$1" "$2" >/dev/null && in_guest web "$3"
}

# Unpacks a distribution, and creates its disk.
unpack() {
  mkdir "$work"/{files,run,shared}
  tar -xzf "distributions/$name.tar.gz" -C "$work/files"
  mv "$work/files/kiln" "$work/boot"
  truncate --size 3G "$work/root.ext4"
  mke2fs -q -t ext4 -d "$work/files" "$work/root.ext4"
  rm -rf "$work/files"
}

# Starts a VM with everything that the tests change, and waits for the guest agent.
start() {
  truncate --size 64M "$work/data"
  echo 'from the host' >"$work/shared/file"
  kiln run --detach --name web --kernel "$work/boot/kernel" --initramfs "$work/boot/initramfs" \
    --extra-arguments 'root=/dev/vda rw' --cpus 2 --memory 1GiB \
    --set cpu.max=4 --set memory.max=2GiB --set lifecycle.on_reboot=restart \
    --set lifecycle.hotplug=true --set lifecycle.forkable=true \
    --disk "path=$work/root.ext4,overlay=$work/overlay" --net --vsock cid=3 \
    --share "$work/shared" >/dev/null
  expect boot '' in_guest web true
}

# Tests the services of the distribution and the network. The neighbour table has a hardware address
# for the gateway only if the gateway has answered.
try_services() {
  expect services running in_guest web '
    if command -v systemctl >/dev/null; then
      systemctl is-system-running --wait; systemctl --failed --no-legend --plain
    elif rc-status --crashed | grep -q .; then rc-status --crashed
    else echo running
    fi'
  expect network 'an address and a gateway' in_guest web '
    ip -4 address show scope global | grep -q "inet 198.18.0.2/30" || echo "no address"
    ip route | grep -q "^default via 198.18.0.1" || echo "no route"
    bash -c "echo >/dev/udp/198.18.0.1/9" 2>/dev/null || ping -c 1 -W 1 198.18.0.1 >/dev/null
    ip neighbour show 198.18.0.1 | grep -q lladdr && echo "an address and a gateway"'
}

# Tests the hotplug of CPUs. On aarch64, Linux supports it since version 6.11. The kernel of Amazon
# Linux has no `CONFIG_ACPI_HOTPLUG_CPU` there: it can start an additional CPU, but receives no
# notification of it, and cannot release one.
try_vcpus() {
  local version
  version=$(in_guest web 'uname -r')
  if [[ $(uname -m) == aarch64 && $(printf '%s\n' 6.11 "$version" | sort -V | head -n 1) != 6.11 ]]
  then
    report 'vCPU hotplug' 'skipped: requires Linux 6.11'
    return
  fi
  # After a panic, the guest would reboot with the requested number.
  in_guest web 'touch /run/first-boot'
  if [[ $name == amazon-2023 && $(uname -m) == aarch64 ]]; then
    expect 'vCPU added' 4 in_resized_guest --cpus 4 '
      echo 1 | tee /sys/devices/system/cpu/cpu[23]/online >/dev/null
      test -e /run/first-boot && nproc'
    report 'vCPU removed' 'skipped: the kernel has no ACPI hotplug of CPUs'
    return
  fi
  expect 'vCPU added' 4 in_resized_guest --cpus 4 'test -e /run/first-boot && nproc'
  expect 'vCPU removed' 1 in_resized_guest --cpus 1 'test -e /run/first-boot && nproc'
}

# Tests the hotplug of memory. The kernel of Amazon Linux has the driver only on x86-64.
try_memory() {
  if [[ $name == amazon-2023 && $(uname -m) == aarch64 ]]; then
    report 'memory hotplug' 'skipped: the kernel has no driver for virtio-mem'
    return
  fi
  # shellcheck disable=SC2016 # The shell of the guest expands it.
  local memory='test "$(sed -n "s/^MemTotal: *\([0-9]*\) kB/\1/p" /proc/meminfo)"'
  expect 'memory added' grown in_resized_guest --memory 2GiB "$memory -gt 1800000 && echo grown"
  expect 'memory removed' small in_resized_guest --memory 1GiB "$memory -lt 1100000 && echo small"
}

# Tests disks and shared directories.
try_devices() {
  local disks='grep -lx data /sys/block/vd*/serial | wc -l'
  kiln device add web --disk "path=$work/data,id=data" >/dev/null
  expect 'disk added' 1 in_guest web "$disks"
  kiln device rm web data >/dev/null
  expect 'disk removed' 0 in_guest web "$disks"
  expect 'directory' 'from the host' in_guest web '
    mkdir -p /mnt/shared; mount -t virtiofs share0 /mnt/shared && cat /mnt/shared/file
    umount /mnt/shared'
}

# Tests copies of the running guest. The file in memory and that on the disk must agree.
try_copies() {
  # shellcheck disable=SC2016 # The shell of the guest expands it.
  local compare='test "$(sha256sum </run/state)" = "$(sha256sum </root/state)" && echo same'
  in_guest web 'head -c 20000000 /dev/urandom >/root/state; sync; cp /root/state /run/state'
  kiln fork web --name copy >/dev/null
  expect fork same in_guest copy "$compare"
  kiln rm --force copy
  kiln snapshot create --with-disks web "$work/snapshot" >/dev/null
  kiln rm --force web
  # The fork has added this layer. The restore creates it with the data in the snapshot.
  rm "$work/overlay.1"
  kiln snapshot restore "$work/snapshot" >/dev/null
  expect restore same in_guest web "$compare"
  expect clock 'at most 2 s off' in_guest web "
    test \$((\$(date +%s) - $(date +%s))) -le 2 && echo 'at most 2 s off'"
}

# Tests a reboot, and a shutdown directly after the agent is available again.
try_end() {
  local errors='dmesg | grep -i "BUG:\|call trace\|soft lockup\|I/O error" || echo none'
  expect 'kernel errors' none in_guest web "$errors"
  in_guest web reboot >/dev/null 2>&1 || true
  # The file was in memory.
  expect reboot rebooted in_guest web 'test ! -e /run/state && echo rebooted'
  expect shutdown '' kiln stop --timeout "$KILN_EXPECT_SECONDS" web
}

# Boots and tests one distribution.
try_one() {
  set -euo pipefail
  name=$1
  work=$(mktemp -d "$PWD/distribution-XXXXXX")
  chmod 700 "$work"
  export XDG_RUNTIME_DIR=$work/run
  trap 'kiln logs web >"distribution-logs/$name.console" 2>&1 || true
    kiln rm --force web copy >/dev/null 2>&1 || true; rm -rf --one-file-system "$work"' EXIT
  ip link set lo up
  # The networks of Kiln require a default route on the host. This interface discards all packets.
  ip link add uplink type dummy
  ip address add 192.0.2.1/24 dev uplink
  ip link set uplink up
  ip route add default via 192.0.2.254
  unpack
  chmod 700 "$work/run"
  start
  report kernel "$(in_guest web 'uname -r')"
  try_services
  try_vcpus
  try_memory
  try_devices
  try_copies
  try_end
}
export -f report expect in_guest in_resized_guest unpack start try_services try_vcpus \
  try_memory try_devices try_copies try_end try_one

# Tests one distribution in a network namespace.
try_in_namespace() {
  local results=distribution-logs/$1.txt status=0
  if [[ $1 == rocky-10 && $(uname -m) == x86_64 ]] && ! grep -qw avx2 /proc/cpuinfo; then
    printf '%-13s %-14s %s\n' "$1" boot 'skipped: requires x86-64-v3, which this CPU lacks' |
      tee "$results"
    return
  fi
  taskset --cpu-list "$KILN_TEST_PROCESSORS" \
    unshare --net -- bash -c 'try_one "$@"' try_one "$1" >"$results" 2>&1 || status=$?
  cat "$results"
  return "$status"
}
export -f try_in_namespace

# shellcheck disable=SC2016 # The inner shell expands the variable.
printf '%s\0' "$@" |
  xargs --null --max-procs 2 --replace='{}' bash -c 'try_in_namespace "$1"' try '{}' || {
  echo "failed: see above" >&2
  exit 1
}
