# 0014: Raw disks

**Context.** Guests need disks backed by files and block devices. Decision 0008 requires
non-blocking tasks, so that one worker can serve many devices.

**Choice.**

- io_uring from the start, with one ring per queue. Neither a flush nor a slow disk blocks the
  worker, so no disk needs a dedicated thread.
- The host page cache is used, as both other projects do by default. A flush is `fdatasync`. A
  driver that cannot request a flush gets durable writes, as the specification leads it to expect.
  By default, Firecracker does not advertise a cache to the guest and does not flush.
- A file that a VM writes to is locked, so that no other VM can use it. Many VMs can share a file
  that they all open read-only. Cloud Hypervisor also locks, but by a different mechanism, so
  neither sees the other's locks.
- A block device that a VM writes to is also claimed (`O_EXCL`). The file lock applies to a path,
  and a device has a different path in each jail. The claim also fails if the host has the device
  mounted. Readers do not claim the device, since many VMs may read it.
- Opening a disk that is in use is retried for half a second. Linux closes the disk of a killed
  process some time after the process dies, and a VM restarted immediately found its own disk in
  use. `udev` also locks a device briefly.
- A zero-sector disk is an error. A network block device has no sectors until a server is
  connected, and a guest that finds no disk is harder to debug.
- A device that loses its server returns an I/O error to the guest for each request, and the VM
  keeps running. Data that was written but not flushed is then lost, as with any disk that has a
  cache: the next flush fails.
- A driver error within a request, such as a nonexistent sector, fails that request. An error that
  leaves no way to respond, such as a descriptor chain without a status byte, breaks the device
  until it is reset.

**Unsafe code.** Only `ring.rs` contains any. It keeps the memory mapped and the request alive while
the kernel may use them. If it is dropped while the kernel may still use them, which can happen only
if a worker exits early, it leaks both. Decision 0123 adds synchronous
requests, which are in `system_calls.rs`.

**Open.** Decision 0128 adds an I/O path for hosts that forbid io_uring, and decision 0127 several
queues. Decision 0129 rejects direct I/O by default and registered buffers. Decision 0301 joins the
flushes of a disk.
