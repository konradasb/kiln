# Host operation

This guide is for administrators of hosts that run Kiln VMs as a service.

## Host requirements

`kiln doctor` checks the host, and says how to fix what is missing. It exits with 3 if the host
cannot run VMs, so provisioning scripts can use it. `--output json` prints the findings for
programs.

| Requirement | Needed for |
|---|---|
| x86-64 processor with VT-x or AMD-V, or aarch64 processor with GICv3, and `/dev/kvm` | every VM |
| Kernel with pages of 4 KiB, the default of most aarch64 distributions | [every VM](errors.md#kiln-e0109) |
| `io_uring` | fast disks. [Disks also work without it](#hosts-without-io_uring) |
| Landlock | [shared directories](shared-directories.md) of VMs that do not run as root, and defence in depth for all VMs |
| `/dev/net/tun` | tap devices and networks created by Kiln |
| `/dev/vhost-net` | network cards with [`vhost = true`](networks.md#vhost-net) |
| `passt` from May 2026 or later | [networks without privileges](networks.md#userspace-networking). Older versions work, but uploads are slow |
| `userfaultfd` | restores that load fragmented snapshots, or memory from a memory server, on demand |
| Control groups version 2 | `kiln jail --cgroup` |
| The files `vmlinux` and `kiln-agent` of the release | [VMs from container images](oci-images.md#kernel). The packages contain both |

- **Access to KVM.** Add each user that runs VMs to the group `kvm`. `kiln jail` needs no group,
  because it creates the device node for the jail user.
- **IP forwarding** (`net.ipv4.ip_forward=1`) for guests on networks created by Kiln, if they are to
  reach other hosts.
- **A Linux VM on a Mac** can run aarch64 VMs with nested virtualization. Use Linux 6.12 in it:
  [guests hang with Linux 6.18 and 7.3](research/fixed-upstream-bugs.md#host-problems-outside-kiln)
  on macOS 26.5.
- **Untrusted guests** need more: follow [the checklist of the threat
  model](threat-model.md#what-you-have-to-do).

Kiln is one static program without a configuration file, a database or a daemon.

### Hosts without io_uring

Some hosts forbid `io_uring`, by the setting `kernel.io_uring_disabled` or by the seccomp profile of
a container. Disks then use synchronous I/O, with one thread for each queue:

- Access to data in the page cache of the host is about as fast as with `io_uring`.
- Access to other data is much slower if the guest sends many requests at once, because each queue
  waits for one request at a time. More [queues](disks.md#queues) help.

`kiln doctor` shows whether the host permits `io_uring`. To permit it until the next boot:

```bash
sudo sysctl kernel.io_uring_disabled=0
```

In a container, use a seccomp profile that allows `io_uring_setup`, `io_uring_enter` and
`io_uring_register`.

## systemd

A VM is an ordinary process, so a service manager can supervise it. This template runs one jailed VM
per instance. The jail directory of the instance `web` is `/srv/kiln/web`, and contains `vm.json`,
the body of the request that creates the VM:

```ini
# /etc/systemd/system/kiln@.service
[Unit]
Description=Kiln VM %i

[Service]
EnvironmentFile=/srv/kiln/%i.env
ExecStart=/usr/bin/kiln jail --root /srv/kiln/%i --user ${JAIL_USER}
ExecStartPost=/usr/bin/curl --silent --show-error --fail-with-body --retry 5 --retry-connrefused \
  --retry-delay 1 --retry-all-errors --output /dev/null \
  --unix-socket /srv/kiln/%i/run/api.sock --json @/srv/kiln/%i/vm.json http://kiln/v1/vms
Restart=on-failure
MemoryMax=1088M
TasksMax=64
CPUQuota=200%

[Install]
WantedBy=multi-user.target
```

```json
{
  "spec": {
    "name": "web",
    "boot": { "kernel": "/vmlinux" },
    "memory": { "size": "1GiB" },
    "disks": [{ "path": "/rootfs.ext4" }],
    "lifecycle": { "on_stop": "exit" }
  },
  "start": true
}
```

- **`/srv/kiln/web.env`** contains `JAIL_USER=61001`, a different number for each VM.
- **`on_stop = "exit"`** ends the service with the VM. The exit code is 0 if the guest powered off,
  and not 0 if it crashed, so `Restart=on-failure` restarts only a VM that failed.
- **`systemctl stop`** shuts the guest down: on `SIGTERM`, Kiln presses the power button. It kills
  the VM after `lifecycle.shutdown_timeout_ms`, 10 s by default. If you raise this limit, keep
  `TimeoutStopSec=` of the unit above it, which is 90 s by default.
- **The console goes to the journal**: `journalctl --unit kiln@web`.

VMs created by `kiln run --detach` do not start with the host. They are stopped after its restart,
and [`kiln start`](#restart-of-the-host) starts them again.

## Capacity

**Memory.** Kiln itself needs 1.3 MiB per idle VM ([benchmarks](BENCHMARKS.md)). The guest can use
all of its memory. Plan for the full size of each guest, unless you control the guests and accept
that the host may run out of memory.

A control group also accounts for the kernel's memory for the VM, such as page tables, and for the
page cache of its disks. Set `memory.max` to the size of the guest plus 64 MiB. In a test, guests of
512 MiB and 2 GiB that used all of their memory needed 11 MiB and 13 MiB of kernel memory. The page
cache came on top, and the kernel reclaims it when the group reaches its limit. A disk with
[`direct_io`](disks.md#direct-io) needs no page cache.

**Kernel image.** Store the `vmlinux` as a sparse file. Kiln does not read its holes, so VMs start
faster and use less CPU time. The kernel in the archive with the example guest is
already sparse. For a kernel of your own, or that of a package, `/usr/lib/kiln/vmlinux`, run this
command once (util-linux). It does not change the content of the
file:

```sh
fallocate --dig-holes vmlinux
```

With the kernel of the benchmarks, 16 VMs started at once in 1.05 s instead of 1.07 s, and a single
guest booted in 114.2 ms instead of 116.9 ms
([decision 0151](decisions/0151-holes-of-kernel-images.md)).

**Many VMs on one host.** An AWS server with 48 cores restored 1,000 VMs from one snapshot, 100 at a
time, in a quarter of a second ([benchmarks](BENCHMARKS.md)). Each idle VM used 2.7 MiB of host
memory. A host for that many VMs needs higher limits than the defaults of most distributions:

| Limit | Reason | Setting |
|---|---|---|
| Tasks | Every VM has several threads | `TasksMax=` of the service or slice, `kernel.threads-max`, `kernel.pid_max` |
| Open files | A program that connects to the API socket of each VM has one descriptor for each | `LimitNOFILE=` of this program |

Commands for several VMs work on up to 32 of them at the same time. The following are single
measurements with idle guests of 128 MiB, on the AWS server above (`m7i.metal-24xl`):

| Running VMs | 1,000 more with `kiln fork --count` | `kiln ps` | Removal of all with `kiln rm --force` |
|---:|---:|---:|---:|
| 2,000 | 0.67 s | 0.19 to 0.42 s | 8.2 s |
| 3,000 | 0.69 s | 0.35 s | 12.5 s |

During a removal, the host kernel deletes the statistics files of each VM in debugfs under a global
lock. The wait for this lock is the largest cost in a profile of the removal of 256 VMs.

A VMM can also register an eventfd for every interrupt with the host kernel. With this design, Kiln
restored only 420 VMs/s on the same server ([decision
0194](decisions/0194-interrupts-without-irqfds.md)).

**CPU.** Each vCPU is a thread, and so is each writable disk whose image or overlay is not on a
tmpfs, unless the disk has [`direct_io`](disks.md#direct-io). The other devices share one more
thread, or `io.workers`. vCPUs can exceed the number of processors. To pin VMs to processors, use
the cpuset of the control group (`AllowedCPUs=` in systemd).

**Networks.** The host runs programs for each new interface, which delays the start of VMs. The deb
and rpm packages install a udev rule that prevents this for Kiln's interfaces. With the rule, ten
clones with a network each start in 118 ms instead of 154 ms (4 CPUs, Debian 13, started by a
script). If you installed Kiln from the archive, add the rule yourself:

```sh
cat >/etc/udev/rules.d/10-kiln.rules <<'EOT'
SUBSYSTEM=="net", KERNEL=="kiln[0-9]*", ENV{SYSTEMD_READY}="0", RUN{builtin}:="net_id"
EOT
udevadm control --reload
```

**Tasks.** A VM needs one thread per vCPU, one per I/O worker, and a few more. A limit of 64 tasks
is enough for a VM with 32 vCPUs. Each shared directory has a process of its own.

**Disk space.** Overlays, snapshots and the files of a console without `keep` grow. An overlay
reaches at most a little more than the size of its disk, and a full snapshot the memory size of the
guest. When the file system is full, the guest gets I/O errors, and the VM continues.

## Monitoring

- **Metrics.** [`kiln metrics`](metrics.md) prints them for all VMs of the user, and
  `GET /v1/metrics` for one.
- **Events.** [`kiln events`](api.md#events) and the API stream each change of a VM's state.
- **Traces.** Kiln exports [OpenTelemetry traces](tracing.md) of its operations, as part of the
  traces of your programs.
- **Host memory of a VM.** Read `memory.current` of its control group.
- **Dashboard and alerts.** [Monitoring](monitoring.md) describes the Grafana dashboard and the
  Prometheus alert rules of Kiln. They report VMs that have [crashed or
  failed](monitoring.md#kilnvmfailed), including those whose process the host has killed.

## Diagnosis

| Symptom | Command |
|---|---|
| A command failed | `kiln explain CODE` with the code of the error |
| A VM does not start | `kiln doctor`, then `kiln logs --kiln web` |
| A VM has stopped | `kiln ps` and `kiln inspect web` show the reason, `kiln logs web` the last console output |
| The guest hangs | `kiln console web`, and `kiln metrics web` for the CPU time of its vCPUs |
| The guest kernel hangs or panics | `kiln dump web web.core`, or `lifecycle.panic_dump` in the spec, then a [debugger](crash-dumps.md). A [snapshot at the panic](snapshots.md#snapshots-at-a-panic) also contains the disks. [GDB](debugging.md) can also attach to the running VM |
| A disk is slow | `kiln_disk_throttled_seconds_total`: a [rate limit](disks.md#rate-limits) may hold it back |
| `Kiln crashed` in the log | A bug in Kiln. [Report it](https://github.com/konradasb/kiln/issues) with the complete message |

- **Kiln's own log** goes to standard error, and to `kiln.log` for a background VM. `--log debug` or
  `KILN_LOG=debug` adds detail, and `--log-format json` writes [JSON](tracing.md#logs).
- **A process killed for a forbidden system call** leaves a record with `type=1326` in the kernel
  log (`journalctl --dmesg`). It means either a bug in Kiln or a guest that has taken over a thread.
  Treat the guest as compromised, and report the record.

## Loss of the control plane

VMs continue to run if the program that controls them crashes, or if the host loses its network. A
[deadline](deadlines.md) pauses or kills a VM that no client has confirmed in time. It also limits
the lifetime of a VM.

## Failures of the host

- **The VM process is killed**, for example by the out-of-memory killer. `kiln ps` shows the VM as
  stopped with the reason `failed`, and so does [`kiln metrics`](metrics.md#state-and-stop-reason).
  `kiln start` boots it again from its disks. Other VMs are not affected.
- **The host crashes.** Data that guests have flushed is on their disks. Overlays need no repair.
  Guest memory is lost, except in snapshots.
- **The runtime directory is removed while a VM runs.** `systemd` does this when the user has logged
  out, unless `loginctl enable-linger` was used. No command can reach the VM any more. `kiln ps`
  prints a warning with the process ID. `kill PID` shuts the guest down, and `kiln start` then
  starts it again.
- **Leftovers.** The network that Kiln created for a VM disappears with the process, also after
  `kill -9`. `kiln rm` removes the VM's directory, and `kiln rm --stopped` removes those of all
  stopped VMs. It also removes the directories of processes that were killed while they created a
  VM, which `kiln ps` does not list. You must remove jail directories, control groups and overlays
  yourself.

### Restart of the host

Background VMs still exist after a restart of the host. `kiln ps` lists them as stopped, with the
reason `failed`, and `kiln start` boots them from their disks with the same options. The console
logs are lost, and so are the changes in temporary overlays.

- **Kiln keeps a record of each background VM** next to its [images](INTERFACE.md#files). The record
  contains the spec, with all secrets in it, such as those in the metadata. Only its user can read
  it.
- **A VM belongs to one runtime directory.** The one of root is `/run/user/0/kiln` in a login
  session, and `/run/kiln` with `sudo` and in services. `XDG_RUNTIME_DIR=/run kiln ps` lists the VMs
  in the latter from a login session.
- **A VM belongs to one directory of images.** After a restart of the host, commands find only the
  VMs whose records are in the directory that `KILN_IMAGES` selects. Once such a command has listed
  a VM, and before a restart, commands with any value of `KILN_IMAGES` can start, fork and remove
  the VM.
- **`kiln rm --stopped` removes all these VMs**, with their data from container images.
- **Disks and other files must exist** at the same paths when a VM starts. Otherwise, `kiln start`
  fails with the path, and the VM stays stopped.

## Upgrades

- **Running VMs keep their version.** Replace the program at any time. A VM uses the new version
  after its process has been restarted.
- **To keep the state of a guest**, snapshot it with the old version, and restore it with the new
  one. Every minor release reads the snapshots of at least the two preceding minor releases
  ([compatibility](snapshot-format.md#version-compatibility)).
- **A downgrade** cannot read snapshots of a newer format.
- **Read the [release notes](releases)** before an upgrade. Before 1.0, minor releases can contain
  [incompatible changes](versions-and-support.md).
- **[Verify the release](verifying-releases.md)** that you install.

## Backups

Back up disks and overlays from a [snapshot](snapshots.md), or while the VM is stopped or paused. A
copy of a disk in use may be inconsistent. A snapshot contains guest memory with its secrets, so
protect it like those secrets.
