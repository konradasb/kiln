# 0064: Asynchronous layer durability on fork

**Context.** A disk is forked by freezing the parent's overlay
([0063](0063-disks-that-fork-with-their-vm.md)). The overlay had to be made durable first, and the
guest was paused while that happened. With a guest that writes steadily, the pause had a median of
31 ms on the SATA disk of an Intel Pentium J5040 server, and reached 1.8 s once in 36 forks. Storage
latency has no upper bound.

**Choice.**

- **A fork only marks the overlay as "being frozen".** This is a single write to the page cache.
  Nothing writes to the overlay after that, and the parent and children resume immediately.
- **A separate process, the settler, makes the overlay durable.** It is forked from the parent once
  the guests are running again, performs the same steps as a commit, marks the overlay as frozen and
  exits. The children therefore do not depend on their parent, which may exit at any time. Nor do
  they ever get a file through which they could modify a layer.
- **Only flushes, snapshots and migrations wait for the settler.** Durable data in an
  overlay depends on the layers below it, so nothing is committed on top of a layer before that
  layer is durable. All guests learn when that is from a pipe that only the settler can write to: a
  byte means that everything is durable. If the settler exits without sending it, the pipe is closed
  and flushes fail, as they do on a broken disk. Reads and writes continue.
- **The settler waits for space if the file system is full.** It repeats the writes every second,
  until no VM needs the layer any more. Flushes wait meanwhile, because a failure would be final for
  the parent and all children. An error of a sync is final, because Linux may have discarded data.
  A layer that waits does not delay those of other disks, which can be on another file system.
- **A snapshot waits after the guest has resumed.** It contains the overlay on top of the layer, but
  only refers to the layer. Its state file, which makes it complete, is therefore written last. A
  migration waits during its passes, while the guest is running.
- **Settlers run in order.** If a VM is forked again shortly afterwards, the new settler waits for
  the previous one, unless all VMs have ended. The order is then irrelevant, because no flush can
  complete any more.
- **The parent does the work itself if it cannot create a process.** It neither waits for space, nor
  longer than 10 s for an earlier settler. All later flushes then fail.
- **After a host crash, such a layer is in its last flushed state.** No overlay on top of it can
  hold durable data, so none has lost anything that a guest was promised. Kiln completes the freeze
  the next time the layer is used, and logs that it did so. While any process holds the layer,
  others are told that the disk is in use.
- **`Vm::fork` returns the settler along with the children,** because the caller has to wait for it
  to exit.

**Rejected.**

- *Each child records in its own overlay what the layer was missing at the fork.* No child would
  have to wait for another process. However, the layer would then have two versions, the layer
  itself and the layer plus a child's records, both with the same number. Merging layers or adding
  another overlay on top would give some guests the wrong version, without an error.
- *A thread of the parent.* If the parent exited, no child could ever flush.
- *The first child to flush makes the layer durable.* That child would need write access to data
  that others read.

**Measured** as for 0063: a release build on the J5040 server, a guest with 256 MiB and one vCPU,
and 36 forks per case with the files on its SATA disk. The figures are indicative only. The guest
was paused for:

| | Median | Longest | Previous longest |
|---|---:|---:|---:|
| No disk with an overlay | 3.8 ms | 5.3 ms | 5.3 ms |
| One overlay disk, nothing written to it | 5.0 ms | 8.8 ms | 7.9 ms |
| One overlay disk, guest repeatedly writing 1 MiB | 3.6 ms | 12.9 ms | 1,782 ms |

In the last case, the median duration of the whole call fell from 92 ms to 5.4 ms. Of that, 1.4 ms
is spent forking the settler, while the guests are running.

**Evidence.** A storage model that forgets any part of the unsynced data crashes at every step of a
freeze and of a child's flush. Data flushed before the fork is always present, and all data is
present if the child's flush was acknowledged. Without the map in the freeze, this test fails. At
the device level, tests show that reads and writes continue while a flush is waiting, that two
settlers finish in the correct order whichever starts first, and that a flush fails if the settler
is gone. Linux guests fork as before, and the settler exits without an error under the same
confinement as its parent.

**Known limits.**

- If the settler is killed, all flushes on top of its layer fail until the VMs are restarted.
- A pending flush prevented the device from quiescing, so a second fork or a snapshot during that
  time waited for the storage. This limit no longer applies to disks with overlays
  ([0222](0222-open-flushes-at-rest.md)).
