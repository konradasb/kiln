# Metrics

Kiln collects metrics for each VM and exports them in the Prometheus text format:

```console
$ kiln metrics web
# HELP kiln_vm_info Always 1, with the version of Kiln as a label.
# TYPE kiln_vm_info gauge
kiln_vm_info{vm="web",version="1.0.0"} 1
...
kiln_disk_bytes_total{vm="web",disk="disk0",operation="read"} 18219008
```

`GET /v1/metrics` returns the same output for one VM. Collection has no measurable overhead, so it
is always on. Metric names are stable, though new metrics may be added.

## Prometheus integration

Prometheus scrapes only HTTP servers, and a VM's API is on a Unix socket. There are two options:

- **One file for all VMs on a host.** The
  [node exporter](https://github.com/prometheus/node_exporter#textfile-collector) reads metrics from
  files, and [a timer](#a-timer-for-the-node-exporter) writes the file.
- **Over the network, from each VM.** [`kiln expose`](remote-access.md) serves the API over mutual
  TLS. Set `metrics_path: /v1/metrics` and `scheme: https`, and give Prometheus a certificate in
  `tls_config`. Anyone who holds such a certificate can also stop the VM.

`kiln metrics` also accepts the URL of a remote VM. If a [gateway](remote-access.md#access-tokens)
serves several VMs at one path, the output contains all metrics that the gateway returns for this
path, whichever VM the URL names.

### A timer for the node exporter

`kiln metrics` finds the background VMs of the user who runs it. It does not find a [jailed
VM](jail.md), or another VM of `kiln serve --socket`: the option `--socket NAME=PATH` adds the VM at
an API socket. `NAME` must be the `name` in the spec of the VM.

The packages install a script and a timer, which are disabled. The script collects the background
VMs of root, and all VMs of the [systemd template](operations.md#systemd), whose jails are in
`/srv/kiln`:

```sh
systemctl enable --now kiln-metrics.timer
```

The script writes to `/var/lib/node_exporter/textfile`. This must be the directory in the option
`--collector.textfile.directory` of the node exporter, and must exist. For another one, set
`TEXTFILE_DIRECTORY` with `systemctl edit kiln-metrics.service`, for example to
`/var/lib/prometheus/node-exporter` for the package of Debian:

```ini
[Service]
Environment=TEXTFILE_DIRECTORY=/var/lib/prometheus/node-exporter
```

Without a package, create these files. The script is `/usr/lib/kiln/kiln-metrics`, and must be
executable:

```sh
#!/bin/sh
# Writes the metrics of the background VMs of this user, and of all VMs of kiln@.service, for the
# textfile collector of the node exporter.
set -eu
directory=${TEXTFILE_DIRECTORY:-/var/lib/node_exporter/textfile}
set --
for socket in /srv/kiln/*/run/api.sock; do
  [ -S "$socket" ] || continue
  name=${socket#/srv/kiln/}
  set -- "$@" --socket "${name%%/*}=$socket"
done
kiln metrics "$@" >"$directory/kiln.prom.new"
mv "$directory/kiln.prom.new" "$directory/kiln.prom"
```

The units are `/etc/systemd/system/kiln-metrics.service` and `kiln-metrics.timer`:

```ini
[Unit]
Description=Metrics of Kiln VMs
Documentation=https://github.com/konradasb/kiln/blob/main/docs/metrics.md#a-timer-for-the-node-exporter

[Service]
Type=oneshot
Environment=TEXTFILE_DIRECTORY=/var/lib/node_exporter/textfile
ExecStart=/usr/lib/kiln/kiln-metrics
TimeoutStartSec=1min
NoNewPrivileges=yes
ProtectSystem=full
RestrictAddressFamilies=AF_UNIX
```

```ini
[Unit]
Description=Metrics of Kiln VMs every 15 s
Documentation=https://github.com/konradasb/kiln/blob/main/docs/metrics.md#a-timer-for-the-node-exporter

[Timer]
OnBootSec=15
OnUnitActiveSec=15
AccuracySec=1

[Install]
WantedBy=timers.target
```

- **Do not join the answers of `GET /v1/metrics` yourself.** Prometheus refuses a file that contains
  a metric twice. `kiln metrics` merges the answers, and removes everything that the process of one
  VM says about another VM. The output has at most 65,536 samples of each VM.
- **A socket without a VM adds nothing.** The script therefore does not fail while a service starts
  or stops.
- **A VM process that does not respond** delays the output by up to 4 s, and one behind `--socket`
  by another 4 s. Several such processes cause no further delay, because the command asks up to 32
  at the same time. The sum is below 10 s, the default of `scrape_timeout` in Prometheus, for an
  exporter that runs the command at each scrape.
- **The service has few rights that it does not need.** It can only connect to Unix sockets, and a run
  that hangs ends after one minute. For a script that connects to remote VMs, add
  `RestrictAddressFamilies=AF_INET AF_INET6`.
- **A failed run keeps the last file,** and [an alert](monitoring.md#kilnmetricsstale) reports its
  age.
- **For VMs of another user,** set `User=` in the service, and `XDG_RUNTIME_DIR=/run/user/UID` in
  its environment.

## Metric reference

Every metric has a `vm` label with the name of the VM. Counters start at zero when a process creates
a VM, including a restored or forked VM, and a stopped VM that `kiln start` starts again. They are
not reset when the guest reboots. `rate()` handles all of these cases.

| Metric | Other labels | Description |
|---|---|---|
| `kiln_vm_process_responding` | | Written by `kiln metrics` only: 1 if the process of the VM has answered, and 0 if it exists but has not answered within 4 s. A VM whose process was killed has no such metric, but the [reason `failed`](#state-and-stop-reason) |
| `kiln_vm_info` | `version` | Always 1. The label holds the Kiln version |
| `kiln_vm_state` | `state` | 1 for the current state of the VM, and 0 for each other state among `created`, `running`, `paused` and `stopped` |
| `kiln_vm_stop_reason` | `reason` | 1 for the reason why the VM has stopped, and 0 for each other [reason](#state-and-stop-reason). All are 0 if the VM has not stopped |
| `kiln_vm_reboots_total` | | Number of guest reboots |
| `kiln_vm_panics_total` | | Number of panics that the guest kernel has [reported](INTERFACE.md#states) |
| `kiln_vm_operations_total` | `operation`, `result` | Number of operations `snapshot`, `fork`, `migration`, and `panic_dump` or `panic_snapshot`, with the [result](#results-of-operations) `completed`, `failed` or `cancelled` |
| `kiln_vm_vcpus` | | Number of vCPUs |
| `kiln_vm_memory_bytes` | | Guest memory size. It changes if memory is added to the running guest |
| `kiln_vm_cpu_seconds_total` | | CPU time of the whole process. Subtract the vCPU time to get what Kiln uses for devices and itself |
| `kiln_vcpu_cpu_seconds_total` | `vcpu` | CPU time of a vCPU, nearly all of it spent in the guest |
| `kiln_vcpu_kvm_events_total` | `vcpu`, `event` | [Events that KVM counts](#statistics-of-kvm), such as `exits` |
| `kiln_vcpu_halt_seconds` | `vcpu`, `phase` | [Histogram of the time](#statistics-of-kvm) that a halted vCPU has waited for an interrupt |
| `kiln_disk_size_bytes` | `disk` | Disk size |
| `kiln_disk_operations_total` | `disk`, `operation` | Number of `read`, `write` and `flush` operations by the guest |
| `kiln_disk_bytes_total` | `disk`, `operation` | Bytes read and written by the guest |
| `kiln_disk_failures_total` | `disk`, `cause` | Number of failed requests. The cause is `host` if the storage of the host failed, and `guest` if the request was invalid, for example a write to a read-only disk |
| `kiln_disk_throttled_seconds_total` | `disk` | Time during which a rate limit allowed no more requests |
| `kiln_pmem_syncs_total` | `pmem` | Syncs of the image of a [pmem device](pmem.md) for the flushes of the guest. One sync can answer several flushes. A read-only image needs none |
| `kiln_pmem_failures_total` | `pmem` | Syncs that failed. The guest reports an I/O error |
| `kiln_pmem_throttled_seconds_total` | `pmem` | Time during which the rate limit allowed no more syncs |
| `kiln_network_frames_total` | `network`, `direction` | Frames that the guest received (`receive`) and sent (`send`). A large frame counts once, even if the host segments it. A card with [vhost-net](networks.md#vhost-net) has no `kiln_network` metrics, but its tap device has counters |
| `kiln_network_bytes_total` | `network`, `direction` | Total size of those frames |
| `kiln_network_lost_frames_total` | `network`, `direction` | Frames that Kiln could not pass on. The host separately counts the frames it drops at the tap device |
| `kiln_network_refused_frames_total` | `network` | Frames from the guest to [destinations it may not reach](networks.md) |
| `kiln_network_throttled_seconds_total` | `network`, `direction` | Time during which a rate limit allowed no more frames |
| `kiln_share_server_running` | `share` | 1 while the file server of a [shared directory](shared-directories.md) is usable, and 0 after it has exited |
| `kiln_share_requests_total` | `share` | Requests of the guest with a reply. A reply can be an error, such as a missing file |
| `kiln_share_bytes_total` | `share`, `direction` | Total size of those replies (`receive`) and requests (`send`): the data that the guest read and wrote, file names, attributes and headers |
| `kiln_share_failures_total` | `share` | Requests that failed because the file server was unusable |
| `kiln_vsock_open_connections` | | Open connections between the guest and programs on the host |
| `kiln_vsock_connections_total` | `begun_by` | Total number of connections, by initiator: `guest` or `host` |
| `kiln_vsock_bytes_total` | `direction` | Bytes transferred over those connections |
| `kiln_balloon_requested_bytes` | | Memory that the guest is asked to give up to the balloon |
| `kiln_balloon_bytes` | | Memory that the guest has given up to the balloon |
| `kiln_guest_memory_total_bytes` | | Memory usable by the guest kernel, as reported by the guest |
| `kiln_guest_memory_free_bytes` | | Unused guest memory |
| `kiln_guest_memory_available_bytes` | | Memory that programs can still obtain without swapping |
| `kiln_guest_memory_file_caches_bytes` | | Memory holding file contents |
| `kiln_guest_swapped_bytes_total` | `direction` | Bytes that the guest read from swap space (`in`) or wrote to it (`out`) |
| `kiln_guest_page_faults_total` | `kind` | Page faults that waited for a disk (`major`), and all others (`minor`) |
| `kiln_guest_out_of_memory_kills_total` | | Processes killed by the guest kernel for lack of memory |

A VM has metrics only for what is in its spec. The `kiln_guest_` metrics require a `balloon` (an
empty one is enough). Their values are reported by the guest itself, so do not trust them if you do
not trust the guest. Kiln queries the guest on each request, and the guest has 100 ms to answer.

### State and stop reason

`kiln_vm_stop_reason` has the reasons of [`kiln ps`](INTERFACE.md#states):

| `reason` | Meaning |
|---|---|
| `powered-off` | The guest powered off |
| `rebooted` | The guest rebooted, and `lifecycle.on_reboot` is `stop` |
| `crashed` | The guest kernel panicked, or a fault shut a vCPU down |
| `killed` | A client or a signal has killed the VM |
| `failed` | Kiln or the host failed. This includes a process that the host has killed |
| `migrated` | The VM runs on the destination of its [migration](migration.md) |
| `deadline` | The [deadline](deadlines.md) of the VM passed, and its action is `stop` |

- **The reason stays** until the VM is started again or removed. A VM with `lifecycle.on_stop =
  "exit"` has no metrics after its stop, because its process ends.
- **A VM whose process was killed,** for example by the OOM killer of the host, cannot export
  metrics. `kiln metrics` then writes `kiln_vm_state` and `kiln_vm_stop_reason` in its place, with
  the reason `failed`, and no other metrics. `GET /v1/metrics` and `kiln expose` cannot do this, so
  use `up` in Prometheus.
- **A VM whose process does not respond** has only `kiln_vm_process_responding`, with the value 0.
- **A VM that panics and continues** has no stop reason, but `kiln_vm_panics_total` increases.

### Results of operations

`kiln_vm_operations_total` has one of these values of `result` for each snapshot, fork and migration
that a client has requested:

| `result` | Meaning |
|---|---|
| `completed` | The client has received the success |
| `failed` | The operation failed or was refused, and the log of the VM contains the error. A fork has failed if one of its children was not created |
| `cancelled` | The client has cancelled the operation or has closed its connection |

- **A completed migration** is counted on the source, which then stops. `kiln migrate` removes the
  source, so the sample is usually never stored. On the destination, the counters start at zero.
- **Requests with invalid values** are not counted, nor are crash dumps that a client requests.

Two more operations exist only for a VM whose spec has the setting with the same name in
`lifecycle`. No client requests them, so only this metric and the log show a failure:

- **`panic_dump`** is the [crash dump](crash-dumps.md#on-a-panic-of-the-guest) at a panic.
- **`panic_snapshot`** is the [snapshot](snapshots.md#snapshots-at-a-panic) at a panic. Once one is
  complete, later panics are not saved and not counted.

Their result is `cancelled` if the VM was stopped before the files were complete.

### Statistics of KVM

KVM counts events for each vCPU, and Kiln exports all of them. They show why a guest is slow:

- **Many exits** make a guest slower than its CPU time suggests. `event="exits"` is their total.
  On x86-64, `io_exits`, `mmio_exits`, `halt_exits` and `irq_exits` show their causes.
- **Page faults** (`pf_taken`) are frequent while the guest touches memory for the first time, for
  example after a restore.
- **Halts** are normal for an idle guest. KVM first polls for a new interrupt, because a wake-up
  takes longer, and then puts the thread to sleep. The label `phase` is `poll_success` for a poll
  that has found an interrupt, `poll_fail` for one that has not, and `wait` for the sleep.

The [documentation of
KVM](https://docs.kernel.org/virt/kvm/api.html#kvm-get-stats-fd) describes the format. The names of
the events are not a stable interface: they differ between x86-64 and aarch64, and a new kernel can
add or rename some. Hosts with a kernel before Linux 5.14 have none of these metrics.

The host memory usage of a VM is not included, because the host measures it better. Put each VM in
its own cgroup with `kiln jail --cgroup`, or let systemd do so, and read the memory usage of the
cgroup.

## Examples

The [dashboard and the alert rules](monitoring.md) contain the most useful queries. Two more:

```promql
# Number of VMs with each version of Kiln, for example during an upgrade
count by(version) (kiln_vm_info)
# 99th percentile of the time that a halted vCPU sleeps
histogram_quantile(0.99, sum by(instance, vm, le) (rate(kiln_vcpu_halt_seconds_bucket{phase="wait"}[5m])))
```

## Internals

| Crate | Content |
|---|---|
| [`kiln-metrics`](../crates/kiln-metrics/README.md) | the metrics and their text format |

Decision records:

- [0088](decisions/0088-metrics.md): Metrics
- [0187](decisions/0187-kvm-statistics-as-metrics.md): KVM statistics as metrics
- [0195](decisions/0195-stop-reasons-as-metrics.md): Stop reasons as metrics
- [0274](decisions/0274-metrics-of-jailed-and-unresponsive-vms.md): Metrics of jailed and
  unresponsive VMs
- [0276](decisions/0276-results-of-operations-as-metrics.md): Results of operations as metrics
