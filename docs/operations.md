# Host operation

This guide is for administrators of hosts that run Kiln VMs as a service.

## Host requirements

`kiln doctor` checks the host, and says how to fix what is missing. It exits with 3 if the host
cannot run VMs, so provisioning scripts can use it. `--output json` prints the findings for
programs. If the host would lose a fix at its next restart, the output also contains the permanent
setting.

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

### Preparation

1. [Verify](verifying-releases.md) and install the package. It contains the program, the kernel and
   the agent for container images, the udev rule for [networks](#capacity), and disabled units for
   [VMs](#systemd) and [metrics](metrics.md#a-timer-for-the-node-exporter).
2. **Make the settings of the kernel permanent.** The first one is for networks that Kiln creates,
   and the second one for hosts that forbid [`io_uring`](#hosts-without-io_uring):

   ```sh
   cat >/etc/sysctl.d/90-kiln.conf <<'EOT'
   net.ipv4.ip_forward = 1
   kernel.io_uring_disabled = 0
   EOT
   sysctl --system
   ```

3. **For guests of different tenants,** add `nosmt` to the command line of the host kernel, and keep
   `/sys/kernel/mm/ksm/run` at 0. [Side channels](threat-model.md#side-channels) explains both.
   Settings in `/sys` are lost at a restart. If a service such as `ksmtuned` turns KSM on, disable
   the service, or let systemd set the value at each start:

   ```sh
   echo 'w /sys/kernel/mm/ksm/run - - - - 0' >/etc/tmpfiles.d/kiln.conf
   ```
4. **Decide about swap.** The host can write guest memory, with the secrets in it, to its swap
   space, and a swapped guest is slow. Use a host without swap, or set `MemorySwapMax=0` in the unit
   or `--cgroup-limit memory.swap.max=0` in the jail. The systemd template does this. `kiln doctor`
   shows the swap space on disks.
5. **Turn nested virtualization off** unless a VM needs [it](nested-virtualization.md). Kiln hides it
   from guests by default. Without it in KVM, no mistake in a spec can offer it to an untrusted
   guest:

   ```sh
   echo 'options kvm_intel nested=0' >/etc/modprobe.d/kiln.conf  # kvm_amd for AMD
   ```
6. **Keep the other parameters of KVM.** `min_timer_period_us` limits the rate of periodic timer
   interrupts, by default to one in 200 µs for each vCPU. Firecracker's guide suggests a higher
   value against the load of `kvm-pit` threads. Kiln does not use the PIT of KVM, so these threads
   do not exist. A limit for the CPU time of each VM, such as `CPUQuota=`, bounds its vCPU threads.
7. **Reserve [huge pages](memory.md)** if the spec of a VM requires them.
8. **Run `kiln doctor`** as the user that will start the VMs: `sudo kiln doctor` for jailed VMs.

**Storage.** Each directory can be a file system of its own. Separate the data of the VMs from the
root file system, so that a full disk does not stop the services of the host:

| Directory | Content | Lost if it is deleted |
|---|---|---|
| `/var/lib/kiln/images`, or `KILN_IMAGES` | Container images, and the records and root disks of the background VMs of root. Other users have `~/.local/share/kiln/images` | Background VMs with their data |
| `/run/kiln` | State, sockets and logs of the background VMs of root. It is in memory, with at most 4 MiB for each [console log](console.md) by default | Nothing that a restart of the host preserves |
| `/srv/kiln/NAME` in the [template](#systemd) | The root directory of a jail, with the disks of the VM | That VM |
| A directory for snapshots | Full snapshots have up to the memory size of the guest, plus its writes to the disks | VMs that were restored from them |

The file systems of overlays and disks must support sparse files.

### Hosts without io_uring

Some hosts forbid `io_uring`, by the setting `kernel.io_uring_disabled` or by the seccomp profile of
a container. Disks then use synchronous I/O, with one thread for each queue:

- Access to data in the page cache of the host is about as fast as with `io_uring`.
- Access to other data is much slower if the guest sends many requests at once, because each queue
  waits for one request at a time. More [queues](disks.md#queues) help.

`kiln doctor` shows whether the host permits `io_uring`, and [the preparation](#preparation) how to
permit it.

In a container, use a seccomp profile that allows `io_uring_setup`, `io_uring_enter` and
`io_uring_register`.

## systemd

A VM is an ordinary process, so a service manager can supervise it. The packages install this
template, which runs one jailed VM per instance. Without a package, copy it to
`/etc/systemd/system/kiln@.service`:

```ini
[Unit]
Description=Kiln VM %i
Documentation=https://github.com/konradasb/kiln/blob/main/docs/operations.md#systemd
After=network.target
RequiresMountsFor=/srv/kiln/%i
StartLimitIntervalSec=10min
StartLimitBurst=5

[Service]
EnvironmentFile=/srv/kiln/%i.env
ExecStart=/usr/bin/kiln jail --root /srv/kiln/%i --user ${JAIL_USER}
ExecStartPost=/usr/bin/curl --silent --show-error --fail-with-body --retry 5 --retry-connrefused \
  --retry-delay 1 --retry-all-errors --output /dev/null \
  --unix-socket /srv/kiln/%i/run/api.sock --data-binary @/srv/kiln/%i/vm.json http://kiln/v1/vms
Restart=on-failure
RestartSec=1
UMask=0077
MemoryMax=1088M
MemorySwapMax=0
TasksMax=64
CPUQuota=200%

[Install]
WantedBy=multi-user.target
```

The jail directory of the instance `web` is `/srv/kiln/web`, and contains `vm.json`, the body of the
request that creates the VM:

```json
{
  "spec": {
    "name": "web",
    "boot": { "kernel": "/vmlinux" },
    "memory": { "size": "1GiB" },
    "disks": [{ "path": "/rootfs.ext4" }],
    "lifecycle": { "on_stop": "exit", "on_reboot": "restart" }
  },
  "start": true
}
```

- **`/srv/kiln/web.env`** contains `JAIL_USER=61001`, a different number for each VM.
- **The files of the VM** must be in the jail before the start:

  ```sh
  install -d /srv/kiln/web
  install --mode 644 /usr/lib/kiln/vmlinux /srv/kiln/web/vmlinux
  install --owner 61001 --group 61001 --mode 600 rootfs.ext4 /srv/kiln/web/rootfs.ext4
  systemctl enable --now kiln@web
  ```

- **Limits for one VM** go to a drop-in file. `systemctl edit kiln@web` creates it, for example with
  `[Service]` and `MemoryMax=4160M` for a guest of 4 GiB. Updates of the package keep this file.
- **`on_stop = "exit"`** ends the service with the VM. The exit code is 0 if the guest powered off,
  and not 0 if it crashed, so `Restart=on-failure` restarts only a VM that failed.
- **`on_reboot = "restart"`** lets the guest reboot within the service. With the default, `"stop"`,
  a reboot ends the service with the exit code 0, and systemd does not start it again.
- **After 5 failures in 10 minutes** the service stays in the state `failed`, and [an
  alert](monitoring.md#kilnservicefailed) reports it.
- **`systemctl stop`** shuts the guest down: on `SIGTERM`, Kiln presses the power button. It kills
  the VM after `lifecycle.shutdown_timeout_ms`, 10 s by default. If you raise this limit, keep
  `TimeoutStopSec=` of the unit above it, which is 90 s by default.
- **The console goes to the journal**: `journalctl --unit kiln@web`. For untrusted guests, [separate
  this journal](#logs) from that of the host.
- **The order at boot and shutdown.** The VM starts after the network and the file system of its
  directory, and the host stops both only after the guest has shut down.
- **`systemd-analyze security`** reports the unit as `UNSAFE`, because `kiln jail` starts as root with
  all capabilities. This tool does not see what [the jail](jail.md) does before the guest exists: it
  drops all capabilities, changes the user and the root directory, and filters the system calls.
  Options such as `PrivateDevices=` or `CapabilityBoundingSet=` would prevent the creation of the
  jail.

VMs created by `kiln run --detach` do not start with the host. They are stopped after its restart,
and [`kiln start`](#restart-of-the-host) starts them again.

### SELinux and AppArmor

The packages contain no SELinux policy and no AppArmor profile, and Kiln needs none. The isolation of
a guest comes from the [jail](jail.md), the system call filters and Landlock. Kiln sets no labels, so
SELinux does not separate VMs from each other, unlike sVirt with libvirt. Kiln's tests do not cover
hosts with a policy for Kiln.

If a policy of the host denies an operation, the command fails with "Permission denied" although the
owner and the mode of the file are correct. The denial is in the log of the host:

```sh
ausearch --message AVC --start recent               # SELinux
journalctl --dmesg --grep 'apparmor="DENIED"'       # AppArmor
```

Distributions have policies for passt, which also apply to the processes that Kiln starts.

### Services without root

Your own guests do not need a jail. A service can run their VMs as an ordinary user. Replace
`ExecStart=` and the path of the socket in `ExecStartPost=`:

```ini
User=vms
SupplementaryGroups=kvm
RuntimeDirectory=kiln-%i
ExecStart=/usr/bin/kiln serve --socket /run/kiln-%i/api.sock
```

Paths in the spec are then those of the host, and the user must be able to access the files.
[Userspace networks](networks.md#userspace-networking) work without privileges. All VMs of one user
can reach each other's processes, so this is not enough for untrusted guests.

### Commands for jailed VMs

`kiln ps` does not list a VM of `kiln jail` or `kiln serve --socket`. Use the path of its API socket
in place of a name. The path must contain a slash:

```sh
kiln inspect /srv/kiln/web/run/api.sock
kiln exec /srv/kiln/web/run/api.sock -- uptime
kiln snapshot create /srv/kiln/web/run/api.sock /snapshots/web
```

These commands need root or the user of the jail. The command creates the files of a snapshot or a
crash dump and passes them to the process, so their paths are those of the host. The files belong to
the user of the command.

Some commands need the runtime directory of a background VM:

| Command | Alternative |
|---|---|
| `kiln logs` | `journalctl --unit kiln@web` |
| `kiln device add` | [the SDKs](sdk/README.md), or a request such as [`PUT /v1/vms/web/disks/data`](api.md) |
| `kiln fork` | the SDKs, with disks and networks that you have created |
| `kiln disk merge --vm` | `kiln disk merge` with the files, and the request `PUT /v1/vms/web/disks/root/merged-layer` |

A command refuses to connect if the process does not have the user that owns the socket, or if
another user than root and yours controls a symbolic link in the path. [Decision
0275](decisions/0275-commands-for-vms-at-an-api-socket.md) explains the rules. `curl` and the SDKs
for other languages than Rust do not apply them.

## Capacity

**Memory.** Kiln itself needs 1.3 MiB per idle VM ([benchmarks](BENCHMARKS.md)). The guest can use
all of its memory. Plan for the full size of each guest, unless you control the guests and accept
that the host may run out of memory.

A control group also accounts for the kernel's memory for the VM, such as page tables, and for the
page cache of its disks. Set `memory.max` to the size of the guest plus 64 MiB. In a test, guests of
512 MiB and 2 GiB that used all of their memory needed 11 MiB and 13 MiB of kernel memory. The page
cache came on top, and the kernel reclaims it when the group reaches its limit. A disk with
[`direct_io`](disks.md#direct-io) needs no page cache.

**Memory overcommit.** The host allocates the memory of a guest when the guest first writes to
it, so the sum of all guests can exceed the memory of the host. If they use it, the OOM killer ends
VMs. With `vm.overcommit_memory=2`, the kernel counts the full size of each guest in advance, and a
VM or a fork can fail to start although memory is free. A [balloon](memory.md) returns unused memory
of guests that cooperate.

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
| ARP entries | The kernel keeps one for each active guest on a network created by Kiln, and discards packets above a limit for the whole host, 1,024 by default | `net.ipv4.neigh.default.gc_thresh3`, and a value below it for `gc_thresh2` |
| Connections | The kernel tracks the connections of all guests on networks created by Kiln, and refuses new ones of all programs once its table is full. Each guest can use [an eighth of it](networks.md#limit-of-connections) | `net.netfilter.nf_conntrack_max` |
| Networks created by Kiln | Linux accepts at most 1,024 chains of packet rules for each hook, and each network needs one | [one rule for all networks](#more-than-1000-networks) |
| Open files | A program that connects to the API socket of each VM has one descriptor for each | `LimitNOFILE=` of this program |

### More than 1,000 networks

Above about 1,000 VMs with `--net`, create one rule for the packets of all guests to other hosts.
Add it to the nftables configuration of the host, such as `/etc/nftables.conf`, so that it also
exists after a restart or a reload of the firewall:

```
table ip kiln {
  chain outgoing {
    type nat hook postrouting priority srcnat;
    iifname "kiln*" ip saddr 198.18.0.0/15 ip daddr != 198.18.0.0/15 masquerade
  }
}
```

If this chain exists, Kiln adds no rules to the host for new VMs. Running VMs keep theirs. Do not
remove the chain while VMs that were started with it are running, because they would no longer reach
other hosts.

Each network takes longer to create than the previous one, because Linux informs all network
namespaces of each new interface. On a small host (Intel Pentium Silver J5040, Linux 6.12), Kiln
created each of the first 50 networks in 3.7 ms, and each one in addition to 2,000 others in 29 ms.
These are medians of 50 networks.

### Many VMs at once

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
guest. When the file system is full, the guest gets I/O errors, and the VM continues. [Alert on free
space](monitoring.md#conditions-of-the-host) before that.

## Monitoring

- **Metrics.** [`kiln metrics`](metrics.md) prints them for all VMs of the user, and
  `GET /v1/metrics` for one.
- **Events.** [`kiln events`](api.md#events) and the API stream each change of a VM's state.
- **Traces.** Kiln exports [OpenTelemetry traces](tracing.md) of its operations, as part of the
  traces of your programs.
- **Host memory of a VM.** Read `memory.current` of its control group. `memory.events` counts how
  often the group reached its limit (`max`), and the kills (`oom_kill`).
- **Dashboard and alerts.** [Monitoring](monitoring.md) describes the Grafana dashboard and the
  Prometheus alert rules of Kiln. They report VMs that have [crashed or
  failed](monitoring.md#kilnvmfailed), including those whose process the host has killed.

## Diagnosis

| Symptom | Command |
|---|---|
| A command failed | `kiln explain CODE` with the code of the error |
| A VM does not start | `kiln doctor`, then `kiln logs --kiln web` |
| A VM has stopped | `kiln ps` and `kiln inspect web` show the reason, `kiln logs web` the last console output |
| The guest hangs | `kiln console web`, and `kiln metrics web` for the CPU time of its vCPUs. [Faults of the guest and of the host](monitoring.md#faults-of-the-guest-and-of-the-host) has the steps |
| Commands report `KILN-E0307` | The process of the VM [does not respond](monitoring.md#kilnvmunresponsive) |
| The guest kernel hangs or panics | `kiln dump web web.core`, or `lifecycle.panic_dump` in the spec, then a [debugger](crash-dumps.md). A [snapshot at the panic](snapshots.md#snapshots-at-a-panic) also contains the disks. [GDB](debugging.md) can also attach to the running VM |
| A disk is slow | `kiln_disk_throttled_seconds_total`: a [rate limit](disks.md#rate-limits) may hold it back |
| `Kiln crashed` in the log | A bug in Kiln. [Report it](https://github.com/konradasb/kiln/issues) with the complete message |

- **Kiln's own log** goes to standard error, and to `kiln.log` for a background VM, which `kiln logs
  --kiln web` prints. It contains the error of each crash or failure of the VM. `--log debug` or
  `KILN_LOG=debug` adds detail. Each line contains the name of the VM, such as `warn: web: …`, once
  the VM exists. `--log-format json` writes [JSON](tracing.md#logs).
- **A process killed for a forbidden system call** leaves a record with `type=1326` in the kernel
  log (`journalctl --dmesg`). It means either a bug in Kiln or a guest that has taken over a thread.
  Treat the guest as compromised, and report the record.

### Logs

A VM can run for months, and its guest can write to the console at any time. This output and Kiln's
own messages have these limits:

| Log | Limit |
|---|---|
| `console.log` of a background VM | The newest 4 MiB, or [`serial.keep`](console.md), and up to a quarter more |
| A file in `serial.path` | None, unless `serial.keep` is set |
| `kiln.log` of a background VM | [One message per hour](tracing.md#logs) from each place in the code, after the first 1,000 |
| The journal of a service | Those of journald: `SystemMaxUse=` for all services together, and `LogRateLimitBurst=` for each |

- **A guest can displace the journal of the host.** journald deletes the oldest entries of all
  services at its limit. A drop-in file for `kiln@.service` with `LogNamespace=kiln` in `[Service]`
  gives the VMs a journal of their own, with its own limit in `/etc/systemd/journald@kiln.conf`.
  `journalctl --namespace kiln --unit kiln@web` then prints the console.
- **`logrotate` needs `copytruncate`** for a file in `serial.path`. Kiln appends to the open file,
  continues at the start after a truncation, and cannot open another file. A file with
  `serial.keep` needs no rotation.

### Clocks

- **A running guest keeps its own time.** Its wall clock starts with the time of the host, and then
  drifts. Steps of the host clock do not reach the guest. Over months, run a time service in the
  guest, such as chrony with an NTP server, or with the clock of the host: `refclock PHC
  /dev/ptp_kvm poll 2` and the driver `ptp_kvm`.
- **Steps of the host clock do not affect Kiln.** Time limits, [deadlines](deadlines.md) and rate
  limits use clocks that only advance. The times of events and log messages are those of the host
  clock, and the numbers of events still increase within a process.
- **A suspension of the host counts only for deadlines.** Other time limits, such as those of
  requests and shutdowns, rate limits and the tokens of the [metadata service](metadata.md) stop with
  the host.

## Loss of the control plane

VMs continue to run if the program that controls them crashes, or if the host loses its network. A
[deadline](deadlines.md) pauses or kills a VM that no client has confirmed in time. It also limits
the lifetime of a VM.

## Failures of the host

| Incident | What you see | Next step |
|---|---|---|
| The VM process is killed | Reason `failed`, `KILN-E0306`. A service restarts | `journalctl --dmesg` for the cause, then `kiln start` |
| The guest panics | Reason `crashed`, or `running (panicked)` | `kiln logs web`, and a [crash dump](crash-dumps.md#on-a-panic-of-the-guest) at the next panic |
| The host restarts | Background VMs are stopped. Enabled services start | [`kiln start`](#restart-of-the-host) |
| The storage is full | I/O errors in the guest, `KilnDiskFailures` | Free space, then [repair the guest](#full-or-failed-storage) |
| The storage hangs | Requests of the guest wait. Snapshots and `kiln rm` can wait too | Repair the storage. The requests then continue |
| A migration fails | [`KILN-E0520`](errors.md#kiln-e0520), `KILN-E0521`: the guest continues on the source | Correct the cause, and try again |
| A migration breaks during the handover | [`KILN-E0522`](errors.md#kiln-e0522): the VM on the source is paused, or its process has ended | Check the destination first. If the VM runs there, `kiln rm` on the source. Otherwise, end the process there, and then `kiln resume` or `kiln start` on the source |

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

### Full or failed storage

A failed write is an I/O error for the guest, and Kiln does not repeat it. Linux usually mounts its
file system read-only after such an error, and does not recover by itself when the storage works
again. Free space or repair the storage first, and then restart the guest: `kiln stop web` and
`kiln start web`. The guest repairs its file system from the journal. If the error was in a
`temporary_overlay`, its data is lost with the restart.

If a flush of the guest has failed, or if the stop reports lost writes, the host has lost data of
the disk. Follow the steps for [lost data](disks.md#failures) before the start.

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

- **Read the [release notes](releases)**, and [verify the release](verifying-releases.md).
- **Running VMs keep their version.** Replace the program at any time, for example with the package
  manager. The new commands also work with the processes of earlier releases of the same major
  version. `count by(version) (kiln_vm_info)` shows the versions that still run.
- **The packages restart no service and stop no VM.** They change only their own files, and keep
  your specs, units and drop-in files. Run `systemctl daemon-reload` after an upgrade, so that the
  next start of a service uses the new unit. A service that restarts after a failure already uses
  the new program.
- **The removal of the packages** stops no VM either. Stop the VMs first, and disable their units:
  `systemctl disable --now kiln@web`. Otherwise they continue until they stop, and cannot start
  again. Your files in `/srv/kiln`, `/var/lib/kiln` and `/etc/systemd/system` remain.
- **A VM uses the new version after its process has been replaced.** There are three ways:

  | Way | Guest |
  |---|---|
  | `kiln stop web && kiln start web`, or `systemctl restart kiln@web` | boots again |
  | A snapshot with the old process, and a restore with the new version | keeps its state, and stands still between the two |
  | [Live migration](migration.md) to a process of the new version, usually on another host | continues |

- **For a fleet,** upgrade one host first, and watch its VMs. Then move the VMs of each further host
  to upgraded hosts, upgrade the empty host, and continue with the next one. A migration requires
  the same or a later version on the destination, so VMs cannot return to a host with the old one.
- **Update the program before the SDKs.** An SDK works with every `kiln` of the same or a later
  version. Agents in the guests can stay ([mixed
  versions](versions-and-support.md#stored-data-and-mixed-versions)).

### Downgrades

Install the earlier package. These rules apply to Kiln 1.0 after a later minor release:

- **Running VMs keep the later version** until they stop.
- **`kiln start` ignores the fields of a spec that Kiln 1.0 does not know**, such as
  `lifecycle.deadline` or the `layer_server` of a disk. The VM then starts without them. Save the
  output of `kiln inspect` before the downgrade. Remove each VM that needs such a field, and create
  it again with a spec for Kiln 1.0. In a spec file, Kiln 1.0 refuses these fields.
- **After a restart of the host, `kiln ps` of Kiln 1.0 lists no background VMs**, because it does
  not read their [records](#restart-of-the-host). The records and the data stay on the disk, and the
  next upgrade lists the VMs again. Until then:
  - do not run `kiln rm` with the name of such a VM, which deletes its record and its data;
  - do not create a VM with the same name, which can replace the record;
  - do not run `kiln image remove`, which does not know that the VMs need the images.
- **A VM without a container image that Kiln 1.0 has removed** is listed as stopped after the next
  upgrade, because its record remains. Remove the VM again.
- **Container images** can be used by both versions.
- **Snapshots:** the earlier release refuses a newer format. `snapshot_format` in the output of
  `kiln version --output json` is the format that a release writes. Keep the snapshots from before
  the upgrade until you no longer need to return.
- **Disks and overlays** can be used if the earlier release knows their format. Otherwise it reports
  an error and does not change them.

## Backups

A copy of a disk in use may be inconsistent. There are three ways to a consistent one:

| Way | The guest | Contents |
|---|---|---|
| `kiln snapshot create --with-disks web /backup/web-1` | runs, except for a short pause | memory, and the writes to all overlays |
| `kiln pause web`, a copy of the disks, `kiln resume web` | is paused during the copy | the disks, as after a power failure |
| `kiln stop web`, a copy of the disks, `kiln start web` | is shut down | the disks, with clean file systems |

- **A snapshot does not contain the images below the overlays,** nor disks without an overlay. Back
  up each image once, and disks without an overlay [during a pause](snapshots.md#creation).
- **A snapshot is not a long-term archive.** It needs a host with the [CPU
  features](cpu-profiles.md#requirements-of-a-snapshot) of the guest, and a release that reads its
  format. Copies of the disks have neither limit.
- **It contains the memory of the guest, with its secrets.** Protect it like those secrets.
- **Use the result of the command.** A failed snapshot leaves no directory, and the exit code is not
  0. The alert [KilnOperationFailed](monitoring.md#kilnoperationfailed) also reports the failure.
- **Also back up** the specs, and the files `/srv/kiln/*.env` or your own assignment of users to
  VMs. The record of a background VM, `vms/NAME/vm.json` in the [image
  directory](INTERFACE.md#files), contains its spec.

**To restore a snapshot,** put the images at their original paths, and choose new files for the
overlays:

```sh
kiln snapshot restore --name web2 --disk disk0=overlay=/srv/overlays/web2.overlay /backup/web-1
```

The VM reads the snapshot for as long as it exists, so do not change or delete the directory. Test
this regularly, on another host.

**To restore copies of disks,** put them at their original paths, and start the VM.

### Removal of a VM

`kiln rm web` removes a background VM, its record, and its data from a container image. These parts
remain:

| Part | Removal |
|---|---|
| Overlays and disks that the spec names | `rm`, if no other VM, fork or snapshot needs them |
| Snapshots | `rm --recursive`, after the removal of all VMs that were restored from them, and of their later incremental snapshots |
| A jail | `systemctl disable --now kiln@web`, then `rm --recursive /srv/kiln/web /srv/kiln/web.env` |
| A control group of `kiln jail --cgroup kiln/web` | `rmdir /sys/fs/cgroup/kiln/web` |
| Network namespaces and tap devices of your own | `ip netns delete web` |
| Container images | `kiln image remove NAME` |

Before you remove the directory of a jail, unmount everything that you have mounted in it.
Otherwise, `rm` deletes the files of the mounted directories.

### Removal of Kiln

The packages stop no VM and delete no data. Remove the VMs first:

1. Stop and disable the services. Otherwise, systemd tries to start them without the program.
   `systemctl list-unit-files 'kiln@*'` and `systemctl list-units 'kiln@*'` print their names:

   ```sh
   systemctl disable --now kiln@web kiln-metrics.timer
   ```

2. Remove the background VMs of each user with `kiln rm --force` and their names, which `kiln ps`
   prints. Root can have VMs in [two runtime directories](#restart-of-the-host).
3. Remove the package with `apt purge kiln`, `dnf remove kiln` or `brew uninstall kiln`. For an
   installation from the archive, delete the directory `kiln`.

These files remain. Delete those that you no longer need:

| Files | Content |
|---|---|
| `/var/lib/kiln`, `~/.local/share/kiln` of each user, and each directory in `KILN_IMAGES` | Container images, and the records and data of VMs that were not removed |
| `/run/kiln`, and `/run/user/UID/kiln` of each user | Empty directories, which disappear with the next restart of the host. On a Mac, `~/.local/state/kiln` |
| `/srv/kiln` | The jails of the services, with the disks of their VMs. [Unmount](#removal-of-a-vm) everything in them first |
| `/etc/systemd/system/kiln@*` | Drop-in files of `systemctl edit`, and units that you have copied. Run `systemctl daemon-reload` afterwards |
| `/etc/sysctl.d/90-kiln.conf`, `/etc/modprobe.d/kiln.conf`, `/etc/tmpfiles.d/kiln.conf`, `/etc/udev/rules.d/10-kiln.rules` | The settings from [the preparation](#preparation) and for [networks](#capacity) |
| `/var/lib/node_exporter/textfile/kiln.prom` | The last [metrics](metrics.md#a-timer-for-the-node-exporter) of the timer |
| Disks, overlays and snapshots at paths of your own | [The data of VMs](#removal-of-a-vm) |
