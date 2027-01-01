# 0291: Removal of images during other commands

**Context.** `kiln image remove` may not remove an image that a VM needs
([0200](0200-oci-images.md)). It read the records of all VMs, and then locked the disk of the image,
which fails while a VM runs. Three cases were not covered:

- A command that creates a VM finds the image before it records the VM. A removal in between left a
  VM without its root disk, or let the command fail.
- A pull unlocked the store between the last step of the conversion and the change of the names. A
  removal in between let the pull fail.
- The removal wrote `names.json` before it removed the disk. On a full disk, this failed, and the
  user could not free any storage.

**Choice.**

- **A command that creates a VM has a shared lock on the disk** from the search of the image until
  the VM is recorded. This is the lock that the process of a running VM has too. If the image was
  removed before the lock, the command searches again, and downloads the image if necessary.
- **A removal locks the disk first, and then reads the records.** A new VM therefore either has the
  lock or is recorded.
- **A pull changes the names under the same lock of the store** with which it moves the disk to its
  final place.
- **A removal deletes the disk, then the record of the image, then the names.** A kill in between
  leaves names that belong to no image, which all commands ignore.

**Consequences.**

- After a kill during a removal, a later import of the same image has the old names again.
- `kiln image remove` with several images reads the records of all VMs again for each of them.
- `kiln image spec` prints a spec for a VM that another program creates later. An image can be
  removed in between, as before.

**Rejected.**

- *The lock of the store during the creation of a VM.* All other commands would wait for the start
  of a process.
- *A record of the VM before the search of the image.* The record contains the path of the disk,
  which is known only after a download.
- *Names without a file of their own.* This would change the format of the store only for the case of
  a full disk.

**Tests.** `crates/kiln-image-store/src/store/tests.rs` removes an image in a loop during its
import, and between the steps of a creation. A test in `crates/kiln-command-line/src/image_vm.rs`
removes an image after the search.
