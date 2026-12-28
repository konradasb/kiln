# 0132: vhost-net as an option

**Context.** A thread of Kiln moves each frame between the queues of a guest and its tap device. The
driver vhost-net of the host kernel can do this in a kernel thread, without system calls. It receives
the notifications of the guest from KVM, and sends the interrupts to KVM. Neither Firecracker 1.19.0
nor Cloud Hypervisor 55.0 supports it.

The kernel accesses the guest memory by itself. It does not report the pages that it writes, which
snapshots of a running VM need ([0107](0107-live-memory-copy-for-snapshots.md)). It also cannot
check whether memory was lost before it sends a frame
([0052](0052-restored-memory-comes-when-it-is-wanted.md)).

**Choice.** The field `vhost` of a network card lets the host kernel serve its queues. The default is
`false`.

- **Kiln's own back end stays in place.** The task of a queue pair passes the queues to the kernel,
  and takes them back at the positions that the kernel has reached. The guest notices neither.
- **Kiln serves the queues whenever it must observe the memory:**
  - while the write log is on, for a snapshot of a running VM or for `memory.track_changes`;
  - while a restored guest lacks some of its memory, or has memory that is mapped from a file.
- **The control thread stops the kernel itself**, before it starts the write log. It does not wait
  for the task, which continues later.
- **A card with vhost-net uses the backend `tap`**, and has no rate limits. The VM has no metadata
  service, because Kiln would have to inspect each frame. It has no `memory.max` either, because the
  kernel would accept addresses in unplugged memory. The spec is refused otherwise.
- **Each queue pair has a connection of its own** to `/dev/vhost-net`. The process opens them before
  it confines itself. Threads of Kiln may issue only the requests that they need.
- **The child of a fork uses Kiln's back end**, and its spec says so. A connection belongs to the
  address space of the process that opened it. [Decision
  0234](0234-vhost-net-in-children-and-for-added-cards.md) gives a child connections of its own.
- **The metrics omit the card.** The kernel counts frames only at the tap device.

**Rejected.**

- *vhost-net by default.* It transfers fewer small packets per second, needs access to another
  device, and lets the guest reach more code of the kernel.
- *The write log of vhost-net (`VHOST_F_LOG_ALL`).* It would let the kernel continue during a
  snapshot. It requires a second log with another layout, and a change of the features of a running
  queue. The change of the back end needs neither, and also covers missing memory.
- *Poisoned pages for lost memory (`UFFDIO_POISON`).* They do not cover memory that is mapped from a
  file.
- *All memory before the guest starts.* A restore on demand would then be impossible.

**Evidence.** A guest with 1 vCPU and 512 MiB on CPUs 2 and 3 of the lab host (Intel Pentium J5040,
Linux 6.12), and its peer on CPU 1. Both back ends ran alternately, in 5 boots each. TCP runs took
2 s, and the others 1 s. The values are medians and ranges:

| | Kiln | vhost-net |
|---|---:|---:|
| TCP request and response, µs | 58.5 (57.6 to 60.5) | 48.2 (47.1 to 48.5) |
| TCP, guest to host, Gbit/s | 13.5 (12.4 to 13.7) | 16.3 (15.5 to 16.4) |
| TCP, host to guest, Gbit/s | 22.4 (19.0 to 24.0) | 22.4 (18.5 to 22.9) |
| 64-byte UDP datagrams, guest to host, 1,000/s | 307 (303 to 313) | 183 (170 to 184) |
| 64-byte UDP datagrams, host to guest, 1,000/s | 241 (239 to 243) | 191 (186 to 197) |

- A round trip takes 18 % less time, because no thread of Kiln has to wake up.
- The CPU time of the VM per gigabyte shows no clear difference: the ranges of the runs overlap in
  both directions.
- A test sends datagrams while the kernel and Kiln alternate 50 times. After each change to Kiln, the
  page of the very next datagram is in the write log.

**Costs.** A card without vhost-net has no additional work. With it, each queue pair has a kernel
thread and one more open file.

**Known limits.**

- After a restore on demand, Kiln continues to serve the card for as long as the memory is mapped
  from the snapshot. With `eager`, the kernel serves it.
- With `memory.track_changes`, the kernel serves the card only until the first snapshot.
- **No combination with `memory.max`.** The memory table of vhost-net would have to follow the
  plugged blocks. Otherwise the guest could let the kernel write to unplugged blocks, and use more
  memory than the host has assigned. Kiln could take the queues back during each request of the
  virtio-mem driver, and then pass them to the kernel with a new table. This is possible, but not
  worth its complexity at present:
  - *The guest controls the number of regions.* It chooses the blocks that it returns, so the 512
    blocks can form 256 separate ranges. vhost-net accepts 64 regions by default. Kiln would have to
    serve the card beyond this limit, so the guest would lose the benefit without a visible reason.
  - *The guest controls the number of requests.* Each one would stop the kernel threads of all queue
    pairs and wake their tasks. The guest could thereby delay the worker of the virtio-mem device,
    which can also serve other devices.
  - *The write log also withdraws the queues.* The permission for the kernel would need an owner for
    each reason, so that the end of a request does not cancel a withdrawal for a snapshot.
  - *The benefit is small.* A resizable VM would gain the shorter round trips from above, and only
    with a card that uses no other function of Kiln.
