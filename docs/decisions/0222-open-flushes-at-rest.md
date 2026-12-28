# 0222: Open flushes at rest

**Context.** Before a fork or a snapshot, every device must come to rest: the queue of a guest has
no request in flight ([0072](0072-devices-that-do-not-come-to-rest.md)). A flush kept a disk busy
until the storage of the host had synced the overlay, and the guest was paused for as long. If the
storage needed more than 5 s, the fork or the snapshot failed with KILN-E0903. The flushes after a
fork were the worst case, because they also wait for the settler that makes the frozen layer durable
([0064](0064-a-fork-does-not-wait-for-the-storage.md)). A second fork during this time waited with
them, although the disk had no system call in flight.

A flush has no effect except durability, so it can be repeated. Two problems had prevented this:

- **The queue.** The saved state of a queue is a single position. All chains before it are complete,
  and later chains can be complete before an open flush.
- **The error.** Linux reports a write error once for each open file description. An abandoned
  `fsync` that fails consumes the error, and the repeated one succeeds although data was lost.

**Choice.** A disk with a kept overlay comes to rest while flushes are open. The next session of the
device repeats them: in the same process, in a child of a fork, or in a restored VM.

- **The queue takes the chains back.** The device writes the heads of the open chains to the last
  entries of the available ring before its position, and moves the position before them. The next
  session finds an ordinary queue, and validates these heads like all others. The format of a
  snapshot does not change, and earlier versions of Kiln restore such a snapshot correctly.
- **The commit of the overlay is abandoned.** The device waits for the reads and writes in flight,
  including pages of the map, but begins no further step. The next session begins a new commit.
- **A sync in flight continues in its ring.** The next session of the same disk receives the result
  before it begins a commit. After a failure, all later flushes fail, as after any failed sync.
- **After a fork, a second descriptor detects the error.** The ring of the frozen layer is closed,
  and nobody receives its result. If a sync was in flight, the settler also syncs the layer through
  the read-only descriptor, which has its own record of errors, before and after it writes the map.
  A snapshot may have consumed an error of this descriptor as well. The layer is then never durable,
  and the flushes of the parent and its children fail.
- **A merged layer waits.** The device replaces its rings but not the overlay
  ([0166](0166-merged-layers-for-a-running-vm.md)). It first waits for the sync in flight, for up to
  5 s.

The specification of virtio reserves the available ring for the driver. Between the return of its
position and the completion of the chains, the driver may not reuse these entries. The drivers of
Linux only write the ring, and never depend on its previous content.

**Rejected.**

- *A list of open chains in the state of the queue.* It adds a field to the snapshot format, even if
  the field is optional, and every change of the format needs a new version number
  ([0048](0048-the-snapshot-format.md)). Earlier versions of Kiln would refuse these snapshots.
  The list would also be a second source of untrusted heads.
- *Completing the flushes before the pause of the vCPUs.* The guest continues to run, but the fork
  still takes as long as the storage. New flushes can arrive during the wait.
- *Waiting for the abandoned sync in the settler.* It cannot receive the result, because the ring
  belongs to the VM process.
- *Completing a flush without its result.* A guest that relies on the flush would lose data after a
  power failure.

**Evidence.** The tests of `kiln-block` stop a disk while a flush waits for a settler, and while the
kernel executes a sync, and then continue in the same device, a parent and a child. A failure that
only the abandoned sync reports makes all later flushes fail, and a frozen layer is not durable
either. A property test compares the chains that a driver adds with those that it receives, for
random sessions with open chains. Tests with Linux guests fork and save a VM while a network block
device withholds its responses.

**Known limits.**

- Other requests still delay the pause: reads, writes, and pages of the map in flight.
- A disk without an overlay waits for its flushes. It cannot be forked, and a snapshot syncs the
  image during the pause in any case. The same sync is necessary for an overlay that is not part of
  the snapshot.
- Without `io_uring`, the worker executes the sync itself, and the pause waits for it
  ([0128](0128-disk-io-without-io_uring.md)). A flush that only waits for a settler does not delay
  the pause.
- A vhost-user back end completes its flushes itself.
- The freeze of an overlay writes its header to the page cache. A file system whose journal is stuck
  can block this write.
- A repeated flush waits for the abandoned sync and then for its own, so it can take longer than
  without the fork or the snapshot.
