# Monitoring

Kiln comes with a Grafana dashboard and alert rules for Prometheus:

| File | Content |
|---|---|
| [`kiln-dashboard.json`](monitoring/kiln-dashboard.json) | An overview of all hosts and VMs, and the details of one VM |
| [`kiln-alerts.yaml`](monitoring/kiln-alerts.yaml) | [Thirteen alerts](#alerts) for conditions that need attention |
| [`kiln-alerts-test.yaml`](monitoring/kiln-alerts-test.yaml) | Unit tests of the rules, for `promtool test rules` |

They use only the [metrics](metrics.md) of Kiln and two metrics of the node exporter. They were
tested with Grafana 13.4.0 and Prometheus 3.17.0.

## Installation

1. **Collect the metrics** of each host with one of the [two
   options](metrics.md#prometheus-integration).
2. **Load the alert rules.** Store the file next to the configuration of Prometheus, and add it to
   `rule_files`:

   ```sh
   curl -fsSLO https://raw.githubusercontent.com/konradasb/kiln/main/docs/monitoring/kiln-alerts.yaml
   promtool check rules kiln-alerts.yaml
   ```

   The rule for [failed services](#kilnservicefailed) needs the systemd collector of the node
   exporter: `--collector.systemd --collector.systemd.unit-include='kiln@.+[.]service'`.

3. **Import the dashboard** in Grafana with *Dashboards*, *New*, *Import*. It needs no changes: the
   data source is a variable. The panel *Firing alerts* reads the alerts from Prometheus, so it
   stays empty without the rules.
4. **Set the scrape interval in the data source** of Grafana to that of Prometheus, or to the
   interval of the timer that runs `kiln metrics` if this is longer. If the interval is too short,
   the rate graphs are empty.

### Host names

The dashboard and the rules take the host from the label `instance`. The node exporter provides one
instance for each host. With [`kiln expose`](remote-access.md), each VM is a scrape target, and thus
an instance of its own. Remove the port from the label, so that the VMs of a host have the same one:

```yaml
metric_relabel_configs:
  - source_labels: [instance]
    regex: "(.+):[0-9]+"
    target_label: instance
```

A VM whose process was killed or does not respond cannot serve its metrics. Use an alert on `up` for
this case. `kiln metrics` [reports such VMs](metrics.md#state-and-stop-reason).

The names of VMs must be unique on each host. Two users can each have a VM `web`, and a dashboard
cannot tell these apart.

### Number of time series

Most time series of a VM come from the [statistics of KVM](metrics.md#statistics-of-kvm): for each
vCPU, one for each event, and 42 for the histogram of halts. The dashboard and the rules do not use
the histogram. If Prometheus has too many series, do not store it:

```yaml
metric_relabel_configs:
  - source_labels: [__name__]
    regex: "kiln_vcpu_halt_seconds_.+"
    action: drop
```

The overview shows sums for each host, and only the 10 VMs with the highest or lowest values. Only
the details of the selected VM have a graph for each of its devices.

## Dashboard

- **The overview** starts with the firing alerts and the load of each host. Below are the VMs that
  use the most CPU time, disk bandwidth and network bandwidth, and those with the least available
  memory.
- **The details** are those of the VM in the variable *VM*. A click on a VM in the overview selects
  it together with its host. If you select a VM in the list, select its host too: with several
  hosts, the graphs combine all VMs with this name.

## Alerts

Alertmanager can route the alerts by the label `severity`. It is `critical` if the host or Kiln has
stopped a VM, or if a guest cannot access its data now. It is `warning` if someone should look at
the problem during working hours.

The thresholds are choices, not measurements. Each section below gives the reason. Adapt them to
your guests.

### KilnVmFailed

**Condition:** a VM has been stopped with the reason `failed` for one minute. **Severity:**
critical.

Either the host has killed the process of the VM, or Kiln has stopped the VM after an error, such as
a lost memory server. `kiln inspect VM` shows the error. If the process no longer exists
(`KILN-E0306`), look in `journalctl --dmesg` for the OOM killer, and for a [forbidden system
call](operations.md#diagnosis), which can come from a compromised guest.

The alert stays active until the VM is [started again or
removed](operations.md#failures-of-the-host). The rule waits for one minute because `kiln start` and
`kiln rm` end the process of a stopped VM shortly before they replace or remove it.

A stopped VM whose process is killed later also gets the reason `failed`, because only the process
knows the previous reason.

### KilnVmUnresponsive

**Condition:** the process of a VM has existed, but not answered `kiln metrics` within 4 s, for
2 minutes.
**Severity:** critical.

No command can reach the VM. The guest can continue nevertheless, because its vCPUs and devices have
threads of their own. Look at the threads of the process:

```sh
ps -L -o tid,stat,wchan:32,comm -p PID
```

- **The state `D`** is a wait in the host kernel, usually for storage. Repair the storage. Even
  `kill -9` takes effect only after the wait.
- **The state `T`** is a process that a signal or a debugger has stopped. `kill -CONT PID` continues
  it.
- **Another state** is a bug in Kiln, a host without free processors, or a process that a guest has
  taken over. The entry of [`KILN-E0307`](errors.md#kiln-e0307) contains the next steps.

For a socket in `kiln metrics --socket`, the alert also fires if the user may not connect to it. The
warning in the journal of the timer contains the error.

### KilnServiceFailed

**Condition:** a service `kiln@NAME` has been in the state `failed` for one minute. **Severity:**
critical.

A VM of the [systemd template](operations.md#systemd) has no metrics after its stop, because its
process ends. systemd restarts it after a failure, and gives up after too many failures in a short
time. `journalctl --unit kiln@NAME` shows the console of the guest and the error of Kiln. After the
repair, run `systemctl reset-failed kiln@NAME` and `systemctl start kiln@NAME`.

For each restart, also of a service that runs again, use `node_systemd_service_restart_total`. The
node exporter exports it with `--collector.systemd.enable-restarts-metrics`.

### KilnVmCrashed

**Condition:** a VM has been stopped with the reason `crashed` for one minute. **Severity:**
warning.

The guest kernel panicked, or a fault shut a vCPU down. The console log (`kiln logs VM`) shows the
last messages of the kernel, and [`lifecycle.panic_dump`](crash-dumps.md#on-a-panic-of-the-guest)
saves the memory at the next panic. The alert stays active until the VM is started again or removed.
An untrusted guest can cause this alert and the next one.

A guest whose kernel has no driver for the [panic device](INTERFACE.md#states) counts as `rebooted`
or `powered-off` after a panic, and causes no alert.

### KilnGuestPanic

**Condition:** the guest kernel has panicked in the last 15 minutes, and the VM is not stopped with
the reason `crashed`. **Severity:** warning.

There are three cases:

- **The guest has rebooted**, with `lifecycle.on_reboot = "restart"`.
- **The VM was started again** after the crash.
- **The kernel has halted**, with the kernel argument `panic=0`. The guest does no work, but the VM
  is `running`. `kiln ps` shows it as `running (panicked)`. The alert ends 15 minutes after the
  panic, even if the guest is still halted.

A guest that panics and reboots in a loop also causes [KilnGuestRebootLoop](#kilnguestrebootloop).

### KilnDiskFailures

**Condition:** a disk request has failed on the host in the last 15 minutes. **Severity:** critical.

A healthy disk has no failures, so the threshold is zero. A guest often mounts a file system
read-only after the first error, and then sends no more writes. A single failure must therefore be
enough, and the alert stays active for 15 minutes. It waits for one minute to report the disks that
fail together in one notification.

Kiln's log (`kiln logs --kiln VM`) has the error, such as a full file system. Invalid requests of a
guest cause no alert: they have the cause `guest`, and are in the details of the VM.

### KilnPmemFailures

**Condition:** a sync of the image of a [pmem device](pmem.md) has failed in the last 15 minutes.
**Severity:** critical.

The guest has flushed data that the storage of the host did not store. The threshold and the
duration have the reasons of [KilnDiskFailures](#kilndiskfailures), and Kiln's log has the error.

### KilnOperationFailed

**Condition:** a snapshot, a fork or a migration of a VM, or the crash dump or snapshot [at a
panic](snapshots.md#snapshots-at-a-panic), has failed in the last 15 minutes. **Severity:** warning.

The VM continues after an operation of a client, and a failed snapshot leaves no directory. Only the
client has received the error, and it may be a job that nobody watches. The threshold is zero,
because each failure can be a missing backup. Cancelled operations do not count.

Kiln's log contains the error: `kiln logs --kiln VM`, or `journalctl --unit kiln@NAME` for a [jailed
VM](operations.md#commands-for-jailed-vms). Repair the cause, such as a full file system, a
destination that does not answer, or a snapshot that is [still in
progress](errors.md#kiln-e0502). Then repeat the operation. A snapshot of a stopped VM also fails,
so exclude such VMs from the job.

The label `operation` is `panic_dump` or `panic_snapshot` if Kiln could not save a panicked guest.
The state of the guest is then lost. Repair the cause, so that the next panic is saved.

### KilnShareServerDown

**Condition:** the file server of a [shared directory](shared-directories.md#failures) of a running
VM has not been running for 2 minutes. **Severity:** critical.

Kiln does not start the file server again. The guest gets an I/O error for each access until the VM
is started again, or restored from a snapshot. The delay of 2 minutes prevents an alert for a VM
that is about to stop.

### KilnGuestRebootLoop

**Condition:** at least 5 reboots of the guest in 15 minutes. **Severity:** warning.

Maintenance of a guest needs one reboot, or a few. A guest that panics while it boots reboots again
and again, because Kiln's default kernel arguments contain `panic=1`. The console log (`kiln logs
VM`) shows the panic. This alert needs `lifecycle.on_reboot = "restart"`: by default, a reboot stops
the VM.

### KilnGuestMemoryLow

**Condition:** less than 5% of the guest memory has been available to programs for 15 minutes.
**Severity:** warning.

Available memory includes the file caches that the guest can reclaim, so a low value does not come
from caching. The guest soon has to swap or to kill processes. The 15 minutes exclude short peaks,
for example during a build. [Add memory](memory.md) to the guest, or reduce the balloon.

This alert and the next one need a `balloon` in the spec. The values are from the guest itself, so
an untrusted guest can cause or prevent both.

### KilnGuestOutOfMemory

**Condition:** the guest kernel has killed a process for lack of memory in the last 15 minutes.
**Severity:** warning.

The kernel kills a process only if it cannot reclaim enough memory, so the threshold is zero. After
the kill, memory is available again, and `KilnGuestMemoryLow` does not fire. The guest's kernel log
names the process.

### KilnMetricsStale

**Condition:** the file with Kiln's metrics is more than 5 minutes old. **Severity:** warning.

The node exporter continues to export the last content of a file. If the timer that runs `kiln
metrics` fails, all values freeze, and the other alerts can no longer fire. Five minutes are 20 runs
of a timer with an interval of 15 seconds. The rule expects a file name that starts with `kiln` and
ends with `.prom`. With `kiln expose`, use an alert on `up` instead.

### Conditions without an alert

- **A VM that has powered off, rebooted, migrated, or was killed by a client or at its deadline.**
  The guest or a client has asked for this stop. *VMs by state* shows the number of VMs for each
  reason.
- **A VM whose process ends with it** (`lifecycle.on_stop = "exit"`), under another service manager
  than systemd. It has no metrics after its stop. The [exit code](INTERFACE.md#exit-codes) of the
  process shows whether the VM failed.
- **A cancelled snapshot, fork or migration.** The client has ended the request or its connection.
  The metric [`kiln_vm_operations_total`](metrics.md#results-of-operations) has the number.
- **A snapshot that nobody has requested,** for example because a timer does not run. Monitor the
  timer, or the age of the files.
- **A crash between two scrapes.** If a VM is started again before Prometheus has read its metrics,
  they never contain the crash. [Events](api.md#events) and the logs of the VM do.
- **Invalid disk requests.** The driver of the guest is at fault, and only its own requests fail.
- **A device at its rate limit.** The limit works as intended. The details of a VM show how long
  each limit holds a device back.
- **Lost and refused frames.** Network protocols handle lost frames, and a refused frame shows that
  the egress rules work. Both are in the details of a VM.
- **High CPU use.** A guest may use all of its vCPUs.

### Conditions of the host

Kiln has no metrics for the resources of the host, because the node exporter has them. Alert on
these too:

| Condition | Metric | Effect on the VMs |
|---|---|---|
| A file system of disks, overlays or snapshots is nearly full | `node_filesystem_avail_bytes` | I/O errors in the guests, and [KilnDiskFailures](#kilndiskfailures) |
| Little available memory | `node_memory_MemAvailable_bytes`, `node_pressure_memory_stalled_seconds_total` | The host kills a VM: [KilnVmFailed](#kilnvmfailed) |
| Killed processes | `node_vmstat_oom_kill` | The same. The counter includes the limits of control groups |
| Storage that hangs | `node_pressure_io_stalled_seconds_total` | Requests of the guests wait, without an error |

## Faults of the guest and of the host

| Observation | Cause |
|---|---|
| `KilnVmFailed`, `KilnVmUnresponsive`, `KilnDiskFailures`, `KilnPmemFailures`, `KilnShareServerDown` | Kiln or the host |
| `KilnServiceFailed` | Either one. The [exit code](INTERFACE.md#exit-codes) in `systemctl status` is 10 if the guest has crashed |
| `KilnVmCrashed`, `KilnGuestPanic`, `KilnGuestRebootLoop`, `KilnGuestMemoryLow`, `KilnGuestOutOfMemory` | The guest |
| The VM is `running` and its process responds, but its service does not | Usually the guest. Continue below |

Kiln does not know whether the programs of a guest work. Probe the service itself, as for a physical
server. If the probe fails while the VM is `running`:

1. `kiln exec web -- true` tests the kernel and the [agent](guest-agent.md) of the guest without a
   network. If it succeeds, look at the program or the network.
2. `rate(kiln_vcpu_cpu_seconds_total[1m])` is near 1 for a vCPU in an endless loop, and near 0 for
   one that waits. The `kiln_*_throttled_seconds_total` metrics increase if a limit in the spec
   holds a device back.
3. `kiln logs web` shows the console, for example with a stuck task or a file system that is
   read-only after an error.
4. `kiln dump web web.core` saves the memory for [an analysis](crash-dumps.md) before you restart
   the VM.

## Changes

`cargo test -p xtask --test monitoring` compares the dashboard and the rules with the metrics that
Kiln exports. After a change of a rule, also run its unit tests. The file with the tests contains
the command.
