# 0085: Online disk resizing

**Context.** A guest that runs out of disk space should get more without a restart. In Cloud
Hypervisor, `vm.resize-disk` sets the length of a raw image, growing or shrinking it, and pauses the
device to do so. In Firecracker, a `PATCH` with the disk's path reopens the file, and the guest sees
whatever size the file has at that point.

**Choice.**

- **A disk is always as large as its file or block device.** The spec has no size field, so no
  configured size can conflict with the file, either when the VM starts again or in a snapshot, whose
  disk must have the same size as before.
- **The request states the size,** rather than only asking Kiln to check it again. A client that has
  grown a volume is told if the resize did not work. The request is safe to send twice.
- **Kiln grows a file itself,** if the guest can write to it. The file is already open for writing,
  so this also works in a jail and over a network, where the client cannot reach the file.
- **Kiln never shrinks anything.** A single wrong unit in a request would destroy a disk. Cloud
  Hypervisor truncates the file to the requested size. With Kiln, shrinking is a deliberate manual
  step: after the guest has released the end of the disk, somebody truncates it and then tells Kiln.
  In between, requests for the removed range fail.
- **Resizing is part of `PATCH /v1/vms/{vm}`.** It identifies the disk by ID, as `overrides` does,
  instead of using a path for each device. All changes to a running VM are therefore in one document.
- **Nothing stops for a resize.** The size is a single number that each request is checked against.
  The guest is notified after the size has changed, so it never requests sectors that do not exist
  yet.
- **No resize while a snapshot is being written.** The snapshot has the size from when it began, and
  would not match the disk afterwards.
- **The control thread may call `ftruncate` and `lseek`.** A guest that took over this thread could
  truncate only disks that it can already write to.

**Open at the time.** A disk with an overlay kept its size, and the request failed. The underlying
image is shared and must remain unchanged, and the overlay stored its data behind a map sized to the
disk. [Decision 0120](0120-disks-larger-than-their-image.md) adds such disks, for new VMs as well.
