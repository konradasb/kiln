# 0240: Snapshots as single open files

**Context.** A client can pass the open directory of a snapshot
([0145](0145-passed-snapshot-directories.md)), but the user of the VM process must be able to read
the files in it. `kiln snapshot create` writes files that only their owner can read. A platform
therefore had to change the permissions of each snapshot, for all users or for the user of each
jail. 0145 rejected one descriptor for each file, because the API and all SDKs would need a new
document for the files of each snapshot in the chain.

**Choice.** `snapshot.files` maps the path of a file in a snapshot directory to an open file, such
as `"/snapshots/3/memory": "/dev/fd/6"`. `path` and `parents` are unchanged.

- **The paths identify the files.** No new document is necessary: a map from text to text exists in
  every SDK. The same paths appear in error messages, although Kiln does not open them.
- **The map replaces files, and is not a list of all files.** Kiln opens each file that is not in
  the map as before. A missing optional file, such as `working-set`, needs no special case, and an
  open directory can be combined with open files.
- **Unknown paths are refused** with a pointer to the entry. The directory must be `path` or one of
  the `parents`, and the name that of a file of a snapshot. Otherwise, a misspelled `working-set`
  would only make the restore slower.
- **The files must be regular ones that are open for reading only,** like layers in
  [0231](0231-snapshots-with-disks-as-open-files.md). A VM process must not be able to change a
  snapshot that other VMs use.
- **Kiln reads the files by position.** If Kiln cannot open a file again through `/proc/self/fd`, it
  uses the open file of the client, whose offset all restores share. Two simultaneous restores would
  otherwise disturb each other.
- **Checks of the content are unchanged.** All sizes, checksums and IDs come from the files, and are
  checked as for a directory.
- **A saved disk becomes the layer `/dev/fd/N`** if the disk has a persistent overlay. The rules of
  0231 for such layers apply, also for `kiln start`.

**Rejected.**

- *A document for each snapshot, with the fields `state`, `memory`, `changed_pages`, `working_set`
  and `disks`.* It is a new type in each SDK, `path` becomes optional, and error messages have no
  name for the snapshot.
- *Open files for all files of a snapshot or for none.* The client would have to know which optional
  files exist, and the map would need a rule for the files of disks that come from a disk server.
- *Only documentation of `chown` or access control lists.* The user of each jail differs, and the
  client may not own the snapshot.

**Known limits.**

- The request can contain at most 253 open files, the limit of Linux for one message. This
  includes the files of a long chain of snapshots.
- The file `initramfs` of a VM from a container image cannot be replaced, because only the command
  line knows it. `overrides` can name another initramfs for the next boot.
- `kiln snapshot merge` and `kiln snapshot inspect` still open the files of a snapshot by their
  paths.

**Proof.** Tests with guests restore a chain of two snapshots with a disk from single files, twice
from the same open files. A jailed VM continues from files that only root can read, and an
unprivileged user restores a snapshot of root with `kiln snapshot restore --file`. Unit tests cover
the shared offset, the refused files and the refused paths.
