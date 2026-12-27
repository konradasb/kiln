# 0009: State and queue ownership

**Context.** Snapshots, live fork and migration need the state of every component. Firecracker and
Cloud Hypervisor have both fixed bugs where a device was saved, paused or reset with requests in
flight:

- Firecracker lost a vsock notification across a restore (#5958).
- Firecracker let a signal interrupt a reset's wait for block requests (#6278).
- Cloud Hypervisor had to drain block I/O before a pause (#8356).
- Cloud Hypervisor stalled vhost-user requests across a pause and resume (#7851).

**Choice.**

- Every device has a plain state type from its first version. To build a device from its spec, Kiln
  first creates that state and then constructs the device from it. Every boot therefore exercises
  the restore path.
- Queue ownership moves between a device's front end and its back end in a worker. Saving a device
  requires taking the queues back, and the worker returns them only when no requests are in flight.
  Code that saves a running device does not compile.
- Each device owns its state type. `kiln-snapshot` provides versioning and a file format for these
  types, and has no knowledge of any of them.

**Open.** A benchmark will decide how a parent and its forks share memory. For that
reason, guest RAM was a memfd from the start, until
[decision 0028](0028-private-guest-memory.md) showed its cost.
