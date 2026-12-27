# 0195: Stop reasons as metrics

**Context.** The metrics contained the state of a VM, but not why it had stopped. Prometheus could
not distinguish a crashed VM from a guest that had powered off. A VM whose process was killed had no
metrics at all, like a removed VM: its process exports the metrics, and `kiln metrics` only printed
a warning. `kiln_disk_failures_total` counted invalid requests of the guest together with failures
of the storage. The alert rules of [0193](0193-dashboard-and-alert-rules.md) had to omit these
cases.

**Choice.**

- **`kiln_vm_stop_reason` has one sample for each reason**, like `kiln_vm_state` for each state. The
  value is 1 for the current reason. The six time series of a VM exist from its creation, and a
  restart sets the reason to 0, so an alert ends by itself.
- **`kiln_vm_panics_total` counts the panics.** A guest can panic and continue, or reboot. A gauge
  for the last panic would miss a panic before a reboot. The name does not start with `kiln_guest_`,
  because those metrics need a balloon.
- **`kiln metrics` writes the state and the reason of a VM whose process was killed.** It reads the
  runtime directory like `kiln ps`, and reports the same reason, `failed`. It needs no daemon.
- **Such a VM has no other metrics.** The counters were in the memory of the process. Zeros would be
  wrong, and the size of a stopped VM is not a load.
- **`kiln_disk_failures_total` has the new label `cause`**, `guest` or `host`. The device already
  knows the cause: it rejects an invalid request before the host receives it. New labels are a
  [compatible change](../versions-and-support.md#stable-interfaces). The selector `cause!="guest"`
  also matches VMs of older versions, which do not have the label.

**Rejected.**

- *The reason as a label of `kiln_vm_state`.* The time series of the state would change with each
  stop, and existing queries for `state="stopped"` would return several.
- *A counter of stops for each reason.* A VM starts again in a new process, so its counters would
  always be 0 or 1. The counter would also need a file to count a killed process.
- *A second metric for failures of the host.* It would need a second rule for the VMs of older
  versions, and the sum of all failures would have to be explained.

**Consequences.**

- A crash between two scrapes stays invisible if the VM is started again before the second one.
- A VM in `kiln jail` is not in the runtime directory, and a VM with `lifecycle.on_stop = "exit"`
  has no process after its stop. Neither has metrics then. The state of the systemd unit shows the
  failure.
- A stopped VM whose process is killed later gets the reason `failed`, as in `kiln ps`.
