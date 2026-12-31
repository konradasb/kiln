# 0268: Sync of shared disks before the migration pause

**Context.** The guest of a [live migration](0175-live-migration-by-precopy.md) knows of writes that
it has not flushed, and these writes must be durable before the destination opens the disk. The
source therefore syncs each disk that is not copied. It did so only during the pause. The host can
cache gigabytes of unwritten data, so the pause could last many seconds, and the limit of the pause
did not include this time. The destination also gives up after 10 s without a message, and the
migration then failed.

**Choice.**

- **Each pass over the memory ends with a sync of these disks,** while the guest runs. The sync
  during the pause writes only the data since the last pass.
- **The estimate of the pause includes the duration of the last sync.** The passes continue while
  they are effective and the estimate is too high. If the storage is too slow for the limit, the
  migration fails with `KILN-E0521`.
- **The source sends a message every second during a sync:** the first page of the memory again. A
  message without content would need a new version of the protocol.
- **The kernel syncs in the background,** with the asynchronous I/O interface that the loader thread
  [already uses](0164-concurrent-syncs-of-a-snapshot.md). A confined thread can neither start another
  thread nor create an `io_uring`.
- **A paused VM has no passes.** The source syncs its disks after the copy of the memory, with the
  same messages. The sync comes before the state, because the destination accepts no memory after it.
- **A cancellation does not abandon a sync.** Linux reports a write error once for each open file.
  Without the result of the sync, a later snapshot would succeed although data was lost. For the same
  reason, a failed sync fails the migration.
- **An overlay is synced without its map,** which only the device knows while the guest runs. The map
  is small, and is written during the pause as before.

**Rejected.**

- **`sync_file_range`** starts the write of the data, but does not flush the cache of the disk, and
  does not write metadata.
- **A sync before the copy of the memory.** The copy takes longer than the sync, so the guest would
  write more data between the last sync and the pause.
- **Snapshots in files.** The user can run `sync` in the guest before, and a snapshot has no limit
  for the pause.
