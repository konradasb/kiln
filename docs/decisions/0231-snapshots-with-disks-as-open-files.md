# 0231: Snapshots with disks as open files

**Context.** A passed snapshot directory ([0145](0145-passed-snapshot-directories.md)) did not
cover the disks. The documentation excluded every snapshot with a disk from a jail, and Kiln
refused a disk with a persistent overlay. A platform that prepares jails in advance would have to
change the root directory of a jail for each restore.

**Choice.** All files of the disks can be descriptors: images, overlays, the directory of a
`temporary_overlay`, layers and the files in the snapshot. The names from
[0093](0093-file-descriptors-in-place-of-paths.md) gain one form.

- **`/dev/fd/N/NAME` is a file in the open directory N.** Linux resolves this path in the same way.
  Only a layer can have such a path. It counts as a reference to N, so the client sends the
  directory with the request.
- **The disks of a passed snapshot use this form.** After a restore onto a persistent overlay, the
  spec lists the files as layers, such as `/dev/fd/5/disk-root`. The replacement rules of 0093
  apply: a restore of a later snapshot has to replace such a layer, and `kiln start` needs the
  directory again.
- **Kiln opens layers before it opens the disk.** It opens them with the rules of 0145: links cannot
  lead out of the directory, and only regular files are accepted. The directory is closed before the
  guest runs.
- **A passed layer must be open for reading only.** A layer never changes, and other VMs may depend
  on it.
- **An image or a layer that Kiln cannot open again is used as it is.** The jail user then needs no
  permission for the file. The descriptor shares its lock with the copy of the client. Locks of
  layers are shared ones, so several VMs can still use the layer.
- **Overlays are always opened again** through `/proc/self/fd`. The jail has had a `/proc` since
  [0163](0163-proc-in-the-jail.md). The jail user must have access to the file itself, but not to
  its path. The error message contains the fix.
- **The checks of the contents are unchanged.** The size of the disk must be the saved one, and
  each layer must belong to the image and the layers below it.

**Rejected.**

- *One descriptor for each file of the snapshot.* 0145 rejects this for the whole snapshot, and the
  disks add no reason for it. [0240](0240-snapshots-as-single-open-files.md) later added this form
  for all files.
- *New numbers for the layers from a snapshot.* The spec would contain numbers that the client never
  chose, and `kiln start` could not say which files it needs.
- *An overlay from a single descriptor.* A fork gives its children the frozen overlay for reading
  only. With one open file description, they could write to a layer that the parent also uses.

**Known limits.**

- `referenced_files` and the socket of a disk server remain paths in the root directory of the jail.
- A passed layer whose freeze was interrupted is refused, because completing the freeze needs write
  access.
- `kiln disk merge` cannot open passed layers. A fork of a VM with a passed overlay requires the
  location of the new overlays.
