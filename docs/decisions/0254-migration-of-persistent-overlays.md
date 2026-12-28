# 0254: Migration of persistent overlays

**Context.** A [live migration](0175-live-migration-by-precopy.md) copied the memory and the contents
of [temporary overlays](0065-overlays-that-go-away-with-their-vm.md). A disk with a persistent
[overlay](0062-overlays-for-disks.md) had to be on storage that both hosts share, although a
read-only image is easy to provide on several hosts, and the overlay contains everything that is
specific to the VM.

A temporary overlay is copied entirely during the pause, like for a snapshot. A persistent overlay
can contain many gigabytes, and its guest expects that flushed data survives a power failure. Both
need another method.

**Choice.**

*Selection*

- **The user names each disk whose overlay is copied:** `--copy-overlay disk0`, or `copy_overlays`
  in the request to the source. Without it, a migration works as before, on shared storage.
- **The destination never replaces a file.** It creates the overlay with `O_EXCL`, before anything is
  copied. A wrong selection on shared storage therefore fails, because the overlay exists.

*Copy*

- **The sectors are a part of each pass over the memory.** The first pass reads all sectors that are
  in the overlay, or in a layer that the spec does not contain. The device then logs each completed
  write and discard, and the next pass copies these sectors with their current content. No request of
  the guest waits for the copy.
- **Each pass sends the sectors before the pages.** At its end, the source waits until the
  destination has synced the sectors. The next passes are therefore small on the storage as well.
- **The limit of the pause includes the overlays.** The estimate consists of the remaining pages, the
  remaining sectors, and the measured duration of a sync. The passes continue while they are
  effective and the estimate is too high, up to the maximum of 30.
- **The copy is one overlay.** Layers that the spec contains must exist on the destination, and
  their IDs are compared. Other layers have no path, so their sectors become a part of the copy.

*Durability and failure*

- **The new overlay has the state "incomplete" in its header** until all sectors are durable. No VM
  opens such a file, so a crash of the destination cannot leave an overlay with missing sectors that
  looks complete. Kiln 1.0 rejects the state as damage.
- **The destination completes the overlay before it confirms the contents:** data, sync, map, sync,
  state, sync. Only then does the source release the VM. Everything that the guest has written before
  the pause is durable at this point, flushed or not.
- **The destination removes the file unless the guest continues there.** After the start of its
  confinement, the process may not be able to remove it. It then resets the state to "incomplete".
- **The copy only reads the overlay of the source.** After a failure, the guest continues with it.
- **The overlay on the source remains after success.** It is a file of the user, and Kiln removes
  no such file. The overlay of a VM from a container image is an exception: Kiln has created it in
  the image store, and removes it with the VM.

*Protocol*

- **The outline of the VM has a new list, `copied_overlays`,** with the ID of the disk, its size, the
  size of its base and the ID of the layers. The list is omitted if it is empty, so other migrations
  have the same messages as before.
- **Kiln 1.0 refuses an outline with an unknown field** before the source sends anything. The version
  of the protocol therefore stays the same. The new messages `sectors`, `zero-sectors` and `sync`
  follow only after the destination has accepted the list.
- **The destination trusts nothing in these messages.** A message has at most 128 parts and 1 MiB.
  Each part must be inside the disk, and each disk in the list. The size of the disk is limited by the
  overlay format. The destination allocates the map in memory only for regions with data.

**Limits.**

- *Another image of the same size is not detected,* like for every overlay.
- *Zeros are detected in units of 4 KiB,* like for the memory.
- *The rate limits of the disk do not apply to the copy.*
- *No lock protects against a guest on both hosts* if the connection ends during the handover. On
  shared storage, the lock of the overlay does. The VM on the source stays paused, and the user must
  check the destination.
- *A crash of the destination can leave a file.* If the crash is between the completion of the
  overlay and the start of the guest, the file looks usable, but is outdated as soon as the guest
  continues on the source. Another attempt finds the file and fails.
- *Contents of temporary overlays are still copied during the pause,* and the limit does not include
  them.
- *A passed descriptor (`/dev/fd/N`) cannot receive an overlay,* because the destination could
  neither create nor remove the file.

**Rejected.**

- *A comparison of the files by the destination,* which would then copy only if they differ. An
  overlay is identified by a random ID, but a copy of the file has the same one. A destination
  that finds an old copy of the overlay could use it as the shared file.
- *A copy of the file of the overlay,* with its map. The file changes while it is read, and also
  contains sectors that a discard has removed from the map.
- *Mirrored writes,* where the guest waits until each write is on both hosts. The copy would always
  end, but the latency of the network would slow down each request of the guest.
- *A copy after the start of the guest on the destination.* A failure of the connection would lose
  data, and the guest would depend on both hosts for a long time.
- *A new version of the protocol.* It would also exclude migrations from and to Kiln 1.0 that work.

**Tests.** Tests without KVM cover the copy of an overlay during writes and discards, the merge of
unlisted layers, invalid messages, and the removal of the file. A property test interrupts the copy
at every step, and checks that no incomplete overlay opens. The fuzz target for migrations contains
the new messages. Tests with KVM move a guest four times while it writes to its disk, and compare
the checksums of all blocks. Others interrupt the migration, and compare the overlay on the source.
