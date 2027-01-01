# 0301: Joint flushes of raw disks

**Context.** Linux reports lost data to one sync for each open file, and the next sync succeeds.
Each flush of a raw disk ([0014](0014-raw-disks.md)) was an `fdatasync` of its own, and a durable
write of a driver without `VIRTIO_BLK_F_FLUSH` was a write with `RWF_DSYNC`. If two of them were in
flight, in one queue or in several ([0127](0127-several-queues-for-disks.md)), only one failed. The
guest took the success of the other as the proof that its data was durable, although that data was
lost. A disk with an overlay has one commit at a time, and every flush after a failed commit fails.

**Choice.** A raw disk has one sync at a time, for the flushes of all its queues.

- **The task of one queue executes the sync** for the waiting flushes of all queues. Later flushes
  wait for the next sync, because the current one may not cover their writes. They fail together
  with the current one.
- **The driver receives the failure before the next sync begins.** Every flush that the device takes
  from a queue until then fails too.
- **Each queue fails the flushes that the driver has submitted before the failure** but that the
  device has not taken yet. The task of every queue is woken, and flushes fail until the task has
  found its queue empty. This also applies after a pause. A flush that the driver has submitted only
  just after the failure can fail as well, which is safe.
- **A later flush succeeds**, as before. The driver has learned of the failure, and may have written
  the data again.
- **A durable write is a write and a joint flush.** The flag `RWF_DSYNC` is no longer used.
- **A stop of the device waits for its flushes**, as before.
- **The VMM remembers each failed flush.** Later snapshots and migrations fail, and a stop of the VM
  reports the error, because the image may lack writes of the guest. The same applies to pmem
  devices, whose only queue already has one sync for all waiting flushes.
- **If the guest and the VMM share the open file of a passed image**, each of their syncs can
  consume the error of the other. A flush whose own sync has succeeded therefore waits for the end
  of a sync by the VMM, and fails if that one has failed. Another sync is not necessary.

One flush at a time needs the same system calls as before. Flushes take an uncontended lock, and
reads and writes take none. Several flushes at once need fewer syncs.

**Rejected.**

- *An open file for each queue*, with an error state of its own. A passed file cannot be opened
  again after the confinement of the process. Several flushes of one queue would still share the
  error.
- *A counter of errors that each flush compares at its end.* The other queue can receive its success
  before the task of the first queue has processed the error.

**Limits.**

- A driver without `VIRTIO_BLK_F_FLUSH` has one more operation for each write. Linux uses the
  feature.
- The error of a write that the guest has never flushed is known only if the host reports it to a
  sync. A stop does not sync raw disks.
- Kiln forgets the failures at its end. [Disks](../disks.md#failures) describes what to do before
  the next start.
