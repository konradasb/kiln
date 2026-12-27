# 0175: Live migration by precopy

**Context.** Live migration moves a running VM to another host. Cloud Hypervisor 55.0 supports it
over TCP with mutual TLS and over Unix sockets. Firecracker 1.19.0 does not support it. Kiln already
has the two main parts: the copy of the memory while the guest runs
([0107](0107-live-memory-copy-for-snapshots.md)) and the restore of a stream directly into the
memory of a new guest ([0097](0097-snapshot-streams.md)).

A snapshot stream cannot be used unchanged. Its machine state comes first and exists only after the
pause, so the whole memory would be sent during the pause. A stream also has one direction, so the
source would not learn whether the VM runs on the destination.

**Choice.** A protocol of its own over one connection in both directions, with the records of a
snapshot stream.

```mermaid
sequenceDiagram
    participant S as Source
    participant D as Destination
    S->>D: spec, CPU and memory layout
    D->>S: accepted
    loop while the guest runs
        S->>D: pages written since the last pass
    end
    Note over S: pause
    S->>D: remaining pages, machine state, temporary overlays
    D->>S: received
    Note over S: unlock the disk images
    S->>D: released
    Note over D: lock the disk images, create the VM, resume the guest
    D->>S: taken over
    Note over S: stop the VM
```

- **The destination checks the spec and the CPU before any memory is sent.** A missing disk image or
  a missing CPU feature ends the migration at the start. Tap devices are checked only when the VM is
  created, after the copy. The guest then continues on the source.
- **The passes follow the rules of 0107.** Pages that contain only zeros need no data. In the first
  pass they are omitted, and later passes name them, because the destination may have old content.
- **The guest never runs on both hosts.** The destination resumes the guest only after `released`,
  and the source never resumes its guest after it has sent `released`, unless the destination
  reports a failure.
- **The guest is never lost.** The source keeps the paused VM until it has received `taken over`. If
  the connection ends between `released` and `taken over`, the result is unknown to the source. The
  VM then stays paused, and the error says to check the destination before a resume. Its devices also
  stay at rest until the resume has locked the disk images again. Otherwise, they would perform the
  queued requests of the guest on disks that belong to the destination.
- **`max_pause` limits the pause.** Kiln estimates it from the remaining pages and the measured
  throughput. If the passes do not reach the limit, the migration fails and the guest continues on
  the source.
- **The VM process receives an open connection** and connects to nothing itself, like all files of
  [0050](0050-who-opens-the-files-of-a-snapshot.md). The client of the migration makes the
  connection to the API of an empty `kiln serve` process. For another host, this API is behind
  `kiln expose`, which encrypts the connection and checks the certificates of both sides. The VM
  process therefore contains no TLS code.
- **Disks must be on storage that both hosts share,** except those with a `temporary_overlay`, whose
  contents are part of the migration.

**Rejected.**

- *The snapshot stream with a second memory section.* Programs that store streams would have to
  handle pages that appear twice, and the replies of the destination have no place in it.
- *The end of the source VM directly after the last byte.* A failure on the destination, such as a
  disk image that cannot be opened, would lose the guest.
- *An automatic resume of the source after a lost connection.* The guest could then run twice, and
  both copies would write to the same disks.

**Known limits.**

- A VM with vhost-user devices cannot be migrated while it runs, because Kiln does not see the
  writes of their back ends.
- [0178](0178-direct-transfer-of-migrated-memory.md) removed the checksum of the first version.
- One connection carries all data. More connections and postcopy are separate steps.
