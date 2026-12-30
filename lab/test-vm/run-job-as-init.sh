#!/usr/bin/env bash
# The init process of a Linux VM that runs a job. It copies the files of the job from the directory
# that the host shares, runs its script, copies the results back, and turns the VM off.
#
# The shared directory contains:
#
#   lab/          the files of the job, for /var/lib/kiln-lab
#   script.sh     the script, which runs in /var/lib/kiln-lab
#   arguments     one argument of the script per line
#   variables     one environment variable of the script per line, as NAME=VALUE
#   result-names  one directory with results per line, relative to /var/lib/kiln-lab
#
# It receives the directory results/, with the file status for the exit code of the script.
set -uo pipefail

export PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root TERM=dumb

# The kernel panics if init ends, so the VM must be turned off in every case.
turn_off() {
  # A test that exceeded its time limit can leave VMs behind, and a running VM blocks the power-off.
  kill -KILL -1
  sync
  echo o >/proc/sysrq-trigger
  sleep 60
}
trap turn_off EXIT

mount -t tmpfs -o mode=1777 tmpfs /tmp
mount -t cgroup2 cgroup2 /sys/fs/cgroup
# On other hosts, systemd enables the controllers for child groups.
echo '+cpu +io +memory +pids' >/sys/fs/cgroup/cgroup.subtree_control
mkdir -p /dev/pts /dev/shm
mountpoint --quiet /dev/pts || mount -t devpts devpts /dev/pts
mount -t tmpfs -o mode=1777 tmpfs /dev/shm
ip link set lo up
modprobe --all loop nf_tables tun vhost_net vhost_vsock
# On aarch64, KVM is a part of the kernel.
if [[ $(uname --machine) == x86_64 ]]; then
  modprobe --quiet kvm_intel || modprobe --quiet kvm_amd
fi
mount -t virtiofs share /share || exit

if [[ ! -c /dev/kvm ]]; then
  echo "error: the host of this VM does not offer nested virtualization" >&2
  exit
fi

# passt requires an address on the host other than the loopback address, and a default route. This
# interface discards all packets.
ip link add uplink type dummy
ip address add 192.0.2.53/24 dev uplink
ip link set uplink up
ip route add default via 192.0.2.1
# The tests start their own name servers, and need one address on the loopback interface and one
# elsewhere.
printf 'nameserver %s\n' 127.0.0.1 192.0.2.53 >/etc/resolv.conf
printf '127.0.0.1 localhost\n' >/etc/hosts
sysctl --quiet net.ipv4.ip_forward=1
# Udev sets these permissions on other hosts.
chown root:kvm /dev/kvm
chmod 660 /dev/kvm

# The tests run more vCPUs than this VM has CPUs, so an idle vCPU must release its CPU immediately.
echo 0 >/sys/module/kvm/parameters/halt_poll_ns

cp -r /share/lab/. /var/lib/kiln-lab/
cd /var/lib/kiln-lab || exit
mapfile -t arguments </share/arguments

# Guests are slower than on a lab host, because each exit of a guest also causes exits of this VM.
export KILN_TEST_PROCESSORS=0-$(($(nproc) - 1)) KILN_TEST_SECONDS=1200 \
  KILN_EXPECT_SECONDS=120 RUST_TEST_THREADS=3
while read -r variable; do
  export "${variable?}"
done </share/variables
bash /share/script.sh "${arguments[@]}"
status=$?
while read -r name; do
  # A script that failed early has no results.
  [[ -d $name ]] || continue
  mkdir -p "/share/results/$name"
  cp -r "$name/." "/share/results/$name/"
done </share/result-names
echo "$status" >/share/results/status
