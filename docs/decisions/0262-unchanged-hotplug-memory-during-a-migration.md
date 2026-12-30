# 0262: Unchanged hotplug memory during a migration

**Context.** The outline at the start of a [live migration](0175-live-migration-by-precopy.md)
contains the plugged blocks of the [hotplug memory](0084-memory-that-grows.md). The destination
allocates the memory from this list, and receives all pages into it. If the final state has other
blocks, the destination refuses the VM.

The guest selects the blocks, and could change them at any time during the copy: after a resize by a
client, after a reboot, or on its own. The migration then failed at its end. A guest that repeatedly
unplugged and plugged one block could prevent every migration.

**Choice.**

1. **The source holds the blocks from the outline until the end of the migration.** The device
   answers requests to plug or unplug blocks with `VIRTIO_MEM_RESP_BUSY` meanwhile. A driver must
   expect this answer at any time. Linux keeps its memory and tries again later. Queries of the state
   work as before.
2. **A client can still change the requested size.** The final state contains it, and the guest
   reaches it after the migration.
3. **A reboot leaves the blocks plugged.** Kiln otherwise unplugs all blocks itself. The new driver
   finds the plugged blocks, and unplugs them before it uses the device. The virtio specification
   provides for this case, because a driver can also be reloaded.
4. **The device notifies the driver of a refused request at the end.** Linux repeats a request only
   after 50 s, and after up to 5 minutes if it is refused again. A configuration change makes it try
   at once. If the migration succeeds, the saved state of the device contains the notification, and
   the destination delivers it. If the migration fails, the source does.

The hold is a value that the copy and the paused machine own, so each end of a migration releases it:
success, failure and cancellation.

The messages between the hosts are unchanged. The choice therefore also works if the destination is
Kiln 1.0. A source with Kiln 1.0 does not hold its blocks, and its migration still fails after a
change.

**Limits.**

- A resize takes effect only after the migration. `kiln inspect` shows the old size until then.
- After a reboot during a migration, the guest has only its boot memory until the migration ends.
- A migration waits at its start for a request that the device is executing.

**Rejected.**

- *A destination that adapts to the final state.* The source would have to send the pages of new
  blocks, and the destination to add and remove blocks during the transfer. This needs new messages,
  so it would not work with Kiln 1.0. The guest would also determine how much memory the destination
  allocates and frees during the copy.
- *Another attempt after a change.* The guest could change its memory during each attempt.
- *The answer `VIRTIO_MEM_RESP_NACK`.* It means that the guest would exceed its requested size, and Linux
  repeats the request at once, in a loop.
