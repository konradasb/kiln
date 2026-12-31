# 0269: Lost writes of removed disks

**Context.** Kiln writes the overlay of a disk completely before it [removes the
disk](0135-pci-hotplug.md) from a running VM. The host can fail to do so, for example because its
storage is full. The disk is then removed nevertheless, because its guest no longer uses it, and the
overlay lacks the writes that the guest has not flushed. Only the log contained this error.
`kiln device rm` and the SDKs succeeded.

**Choice.** The VM has a field `lost_writes` with the error of each such disk, by ID.

- **Clients read the field in the response that shows the end of the removal.** All of them already
  request the VM until the disk is gone. The disk disappears and the error appears at the same time.
- **An entry exists until a device with the same ID is added,** so an error never belongs to an
  earlier disk.
- **The field also contains disks that a reboot or a stop has removed.** The spec no longer contains
  them, so the error of the stop does not include them.
- **The entries do not survive the process of the VM.** After a migration, only the source has them.

**Rejected.**

- **An error in the event `disk-removed`.** A client that follows the events receives the earlier
  ones first, and cannot tell whether a later disk with the same ID was removed too.
- **An error in the response to the request.** The removal takes as long as the guest needs, and the
  request does not wait for the guest.
- **A disk that stays until its overlay is complete.** The guest cannot use the disk any more, and the
  host may never have enough space. A client would wait without knowing the reason.
