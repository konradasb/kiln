# 0276: Results of operations as metrics

**Context.** A VM continues after a failed snapshot, fork or migration. Only the client received the
error, so an operator had to monitor each job that runs such a command. Without such monitoring,
failed backups were not noticed.

The metrics of Firecracker 1.19.0 contain the duration of the last snapshot, but no result. Cloud
Hypervisor 55.0 has counters only for devices.

**Choice.**

- **`kiln_vm_operations_total` counts the ends of snapshots, forks and migrations**, with the labels
  `operation` and `result`. The process of the VM counts them, so the client does not matter.
- **The result is `completed`, `failed` or `cancelled`.** A client cancels an operation with its
  disconnection, for example after Ctrl-C. This is often intended, so it is a result of its own and
  causes no alert.
- **A refused operation has failed**, such as the snapshot of a stopped VM: the client did not get
  what it wanted. Only a request with an invalid value does not count, because Kiln rejects it before
  it looks at the VM.
- **A fork with one failed child has failed.** The metric counts requests, not children.
- **All combinations exist from the start**, with the value 0. Without them, `increase()` would miss
  the first failure.
- **The process logs the error of each failure**, so an operator can find the cause after the alert.

**Rejected.**

- *A metric for each operation.* A rule and a graph for all operations would need three names.
- *The error code as a label.* Each code would add a time series. The log has the code's text.
- *A duration of each operation.* [Traces](../tracing.md) contain it, with its parts.

**Consequences.**

- A completed migration is rarely visible: the source stops, and `kiln migrate` removes it. Its stop
  has the reason `migrated`.
- A migration that fails at a destination counts only on the source.
- Snapshots and crash dumps at a panic of the guest do not count, because no client requests them.
  Their failures are in the log.
