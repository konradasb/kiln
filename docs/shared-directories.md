# Shared host directories

A VM can share directories of the host with its guest, for source code, data sets or build output:

```sh
kiln run -f vm.toml --share src --share path=/srv/models,tag=models,read_only=true
```

The guest mounts each directory by its tag, over virtio-fs:

```sh
mount -t virtiofs share0 /mnt
mount -t virtiofs models /models
```

## Configuration

In the spec, the same directories are:

```toml
[[shares]]
path = "src"             # tag = "share0", from its position

[[shares]]
path = "/srv/models"
tag = "models"
read_only = true
```

The reference lists the [fields of a shared directory](vm.schema.json#shares).

If the spec has `lifecycle.hotplug = true`, `kiln device add` and `kiln device rm` [add and remove
directories](hotplug.md#adding-a-shared-directory) while the VM runs.

## Requirements

- **The guest needs** Linux 5.4 or later with `CONFIG_VIRTIO_FS`.
- **The host needs** Landlock, or Kiln must run as root. Without both, a guest that takes over the
  file server could open other files of the user. `kiln doctor` reports whether the host has
  Landlock. No other program, no shared guest memory and no privileges are necessary.
- **On a Mac**, a sandbox profile takes the place of Landlock, and some [details
  differ](macos.md#shared-directories).

## Behaviour

- **Both sides see each other's changes.** The guest caches names and attributes for up to 1 s, so a
  change by the host can take that long to appear. inotify in the guest does not report changes by
  the host.
- **File ownership** depends on the user who runs Kiln:
  - **root**: a new file belongs to the numeric user and group ID of the guest process that created
    it.
  - **Any other user**, also in a jail: every new file belongs to that user, and the guest can
    access only what that user can access.
- **`read_only = true`** is enforced on the host. The guest gets `Read-only file system`, whatever
  its mount options are.
- **Symbolic links are resolved in the guest.** A link to `/etc/passwd` leads to the guest's own
  file.
- **Extended attributes** are off by default ([below](#extended-attributes)).
- **Not supported:** POSIX ACLs, device nodes, the set-user-ID and set-group-ID bits on files, and
  locks between the guest and the host.
- **`chmod` of a file fails with `Operation not permitted`** if the new mode has the set-user-ID or
  set-group-ID bit, even if the file has the bit on the host. Directories can have the set-group-ID
  bit.
- **`chmod` works only on regular files and directories that Kiln can open.** For a Unix socket or a
  FIFO, it fails with `Operation not supported`. If Kiln does not run as root, `chmod 000 file` in
  the guest can be undone only on the host.

## Extended attributes

Some programs in the guest need extended attributes on the files of a shared directory:

- package managers and `setcap`, which store the capabilities of a program;
- an overlay file system with its upper directory on the shared directory, as container engines use.

```sh
kiln run -f vm.toml --share path=src,extended_attributes=true
```

Without this option, they fail with `Operation not supported`.

**Attributes that have a meaning for Linux get another name on the host.** The guest does not notice
this. Its attributes therefore give no privileges on the host, and those of the host remain hidden:

| Guest | Host |
|---|---|
| `user.NAME` | `user.NAME` |
| `security.NAME` | `user.kiln.security.NAME` |
| `trusted.NAME` | `user.kiln.trusted.NAME` |

- Only regular files and directories can have attributes.
- The file system on the host must support `user` attributes, and limits their size. On ext4, all
  attributes of a file usually have to fit into 4 KiB.
- A tool on the host that copies the directory must copy `user` attributes too, for example
  `rsync -X`.

**The option makes writes slower.** The file server has to remove the capabilities of a file before
each write, so all writes pass through it. On an Intel Pentium J5040, a guest with 2 vCPUs writes
blocks of 4 KiB at 14,700 IOPS with the option, against 43,100 IOPS without it. It creates 2,080
instead of 2,600 small files per second (directory on a tmpfs, medians of 5 boots).

## Forks and snapshots

**A shared directory is never copied.** After `kiln fork`, the parent and all children write to the
same files. They keep their open files and positions, but nothing coordinates their writes. Give
each child a subdirectory of its own, or share the directory read-only. For a private file system
per child, use a [disk with an overlay](overlay-format.md).

**A snapshot contains the names of the files that the guest knows, not their content.** On restore,
Kiln opens the same directory again. If it is elsewhere on this host, pass the new path:

```sh
kiln snapshot restore warm --share share0=/srv/copy
```

- An open file returns `ESTALE` after the restore if it was replaced or deleted before the snapshot,
  or deleted since.
- It also returns `ESTALE` if the host has replaced the file since the snapshot, for example with
  `mv`. In a copy of the directory, and on file systems without creation times such as overlayfs,
  Kiln identifies files by name and uses the new file.
- If Kiln does not run as root, a file that the guest has open for writing returns `EACCES` after the
  restore if its mode does not permit writing, for example `0444`.
- The guest may have cached pages of files that have changed since the snapshot. It uses the new
  content after it opens the file again. To be safe, unmount the directory before the snapshot.

## Performance

Kiln transfers the content of an open file directly between the page cache of the host and the
memory of the guest. On an Intel Pentium J5040, a guest with 1 vCPU transfers a file on a tmpfs at
these rates (`fio` with direct I/O, median of 5 boots, [decision
0148](decisions/0148-direct-access-to-shared-files.md)):

| Guest I/O | Rate |
|---|---:|
| 1 MiB read, queue depth 1 | 3,227 MiB/s |
| 1 MiB write, queue depth 1 | 2,295 MiB/s |
| 4 KiB random read, queue depth 1 | 45,510 IOPS |
| 4 KiB random read, queue depth 32 | 150,311 IOPS |

- **The file server uses memory for each file that the guest has in its cache**: about 350 bytes for
  a file with a short name, and up to 850 bytes with the longest names. The maximum is 2²⁰ files, so
  a guest can make the server of a directory use up to 900 MiB. A control group with a
  `memory.max` should allow for this.
- **Operations on names and attributes are slower**, because the file server handles them one after
  the other: a shell in the guest creates about 3,100 small files per second. For a build with many
  small files, use a [disk](disks.md), and share only the sources and the results.
- **`extended_attributes` makes writes slower**, because the file server handles each of them.

## Failures

- If the directory cannot be opened, the VM is not created
  ([KILN-E0418](errors.md#kiln-e0418)).
- If the file server exits while the VM runs, all access to the directory fails with `Input/output
  error`, and the VM continues without it. The metric `kiln_share_server_running` is then 0
  ([metrics](metrics.md)). A snapshot and restore starts a new server. Files that were open before
  the exit still fail, and programs must open them again.

## Security

The guest controls every byte and every name in a writable directory. **Do not trust its contents on
the host**: a script, a Git hook or a symbolic link in it may come from the guest. See the
[threat model](threat-model.md#shared-directories).

Each directory has its own server process, which can access no other files.

## Internals

| Crate | Content |
|---|---|
| [`kiln-shared-directory`](../crates/kiln-shared-directory/README.md) | the virtio-fs device |
| [`kiln-file-server`](../crates/kiln-file-server/README.md) | the confined process that executes the file operations |

Decision records:

- [0099](decisions/0099-shared-host-directories.md): Shared host directories
- [0147](decisions/0147-extended-attributes-in-shared-directories.md): Extended attributes in shared
  directories
- [0148](decisions/0148-direct-access-to-shared-files.md): Direct access to shared files
- [0237](decisions/0237-hotplug-of-shared-directories.md): Hotplug of shared directories
- [0258](decisions/0258-metadata-requests-of-shared-directories.md): Metadata requests of shared
  directories
- [0265](decisions/0265-shared-directories-on-macos.md): Shared directories on macOS
