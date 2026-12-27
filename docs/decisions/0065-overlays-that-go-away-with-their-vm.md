# 0065: Temporary overlays

**Context.** A sandbox runs a workload and is then discarded. An overlay
([0062](0062-overlays-for-disks.md)) lets it share its disk, but every guest flush waits for the
storage, for data that will never be read again. The overlay file also has to be removed by someone,
even if the VM was killed.

**Choice.**

- **A disk takes `temporary_overlay = "/var/tmp"`** in place of `overlay`. The value is a directory.
  Kiln creates a file there and immediately unlinks it. The host frees the space when the last
  process holding the file exits, however it exits. The user chooses the directory, and therefore
  whether the data is stored on disk or, as with `/dev/shm`, in memory.
- **Flushes complete immediately.** A flush guarantees that the data survives a host crash, and
  after a host crash there is no VM left to read it. For the same reason, the map is kept only in
  memory. If the guest reboots, or is started again in the same process, it sees everything it
  wrote.
- **A fork turns a temporary overlay into a layer, like any other overlay**
  ([0063](0063-disks-that-fork-with-their-vm.md)), and nothing has to be made durable. The layer is
  also unnamed. It exists as long as one of the guests on top of it holds it open, so a parent can
  exit before its children. The spec cannot name such layers and does not list them.
- **Only temporary overlays can be stacked on a temporary overlay.** A persistent overlay on top of
  one could never be opened again. The reverse works: the children of a VM with a persistent overlay
  can use temporary ones.
- **A VM with a temporary overlay can be snapshotted only together with the overlay.** The guest
  knows what it wrote, and would corrupt its file system if that data were lost.
  [0066](0066-disks-in-snapshots.md) describes how this works.

**Rejected.**

- *A setting that makes Kiln ignore flushes on any overlay.* A file that persists but may be
  corrupted after a crash is a trap. A temporary overlay leaves nothing behind. Firecracker ignores
  flushes on every disk by default: its cache type `Unsafe` does not offer flushes to the guest
  (`docs/api_requests/block-caching.md`).
- *`overlay = "temporary"`.* `temporary` is also a valid file name.
- *`O_TMPFILE`, which never gives the file a name.* Not all file systems support it, and reopening
  the file read-only requires `/proc`, which a jail may lack. The cost of creating and then
  unlinking the file instead: if Kiln is killed between the two steps, an empty file is left behind
  whose name begins with `.kiln-overlay-`.
- *Memory as the default.* A guest that fills its disk would consume the host's memory.

**Measured** with `fio` in a guest on an Intel Pentium J5040 server: 4 KiB random writes, files on
its SATA disk, five interleaved runs of 2 seconds each. The figures are indicative only. The host
also ran other services.

| Writes per second | Raw disk | Overlay | Temporary overlay |
|---|---:|---:|---:|
| Queue depth 32, median | 97,984 | 100,459 | 100,551 |
| Queue depth 1, flush after each write | 0 to 117 | 0 to 120 | 10,536 to 13,204 |

A zero means that the first flushes took the storage longer than the whole run.

**Evidence.** The directory is empty while the VM runs, and the space is reclaimed. A guest reads
back what it wrote after a flush, without a flush, and after its parent has exited. The map in the
file stays empty. A child with a temporary overlay does not wait for a layer that is not yet
durable. A persistent overlay on top of a temporary one is rejected.

**Known limits.**

- Linux still writes the data back to storage after a while, as for any file. A memory-backed
  directory avoids this.
- If some of that writeback fails, the guest finds out only when it reads the data.
