# 0208: Disks of image VMs in snapshots

**Context.** Kiln creates the overlay and the initramfs of a VM from a container image, and removes
them with the VM ([0200](0200-oci-images.md)). A snapshot contained neither, unless the user passed
`--with-disks`. Without this flag, a restore needed the original overlay, and there was no correct
way to provide it:

- While the original VM exists, even stopped, its process holds the lock of the overlay.
- `kiln rm` releases the lock, but deletes the overlay.
- The guest has changed the disk since the snapshot, so the memory in the snapshot no longer matches
  the file system. The lock prevented this damage.

A restored VM also referred to the initramfs of the original one. After `kiln rm` of the original
VM, `kiln start` failed for a stopped restored VM.

**Choice.**

- **`kiln snapshot create` always includes a disk whose overlay Kiln has created.** This is the rule
  of [0066](0066-disks-in-snapshots.md) for temporary overlays: a snapshot contains what would be
  lost with the VM. The overlays of the user still need `--with-disks`.
- **A restored VM has an overlay and an initramfs of its own**, in its directory next to the images.
  `kiln rm` removes them. A path that the user specifies has precedence.
- **The directory of a snapshot contains the initramfs**, in the file `initramfs`. It has about 1
  MB, most of which is the guest agent. It contains the environment of the program, like the memory
  in the snapshot.
- **Only the command line does this.** The API and the SDKs do not know images. Their clients choose
  the disks of a snapshot and the overlays of a restore.
- **The initramfs remains until the end of the VM**, also for a VM in the foreground, because each
  snapshot reads it. If `kiln run` is killed, it remains until `kiln rm` or the next VM with the same
  name.
- **The initramfs of a snapshot is untrusted.** Kiln does not follow a symbolic link, because the
  guest would otherwise receive the content of a file of the host.

**Rejected.**

- *No lock for a stopped VM.* The restore would succeed with the changed disk, and corrupt the file
  system of the guest.
- *An error that recommends `--with-disks`.* The error would come at the restore, when the state of
  the original VM may be lost.

**Known limits.**

- A stream contains no initramfs. A VM from a stream can start again only while the original
  initramfs exists. A new VM with the name of the original one replaces this file, and Kiln does not
  notice it. The restore of a directory never uses the original path.
- A direct restore from a stream needs a temporary overlay
  ([0097](0097-snapshot-streams.md)): `--disk root=temporary_overlay=/var/tmp`.
