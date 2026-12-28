# 0145: Passed snapshot directories

**Context.** `/dev/fd/N` replaces every path of a spec
([0093](0093-file-descriptors-in-place-of-paths.md)), but a restore still needed paths for the
snapshot directory, its parents and the socket of a memory server. A platform that restores one
snapshot in many jails had to put the snapshot into the root directory of each jail.

**Choice.** `/dev/fd/N` also stands for an open directory in `snapshot.path` and
`snapshot.parents`, and for an open connection in `snapshot.memory.socket`.

- **Kiln opens the files relative to the directory,** with `openat2`. The permissions of the
  directory and its files apply to the VM process, but those of the directories above do not. A
  platform can thus keep readable snapshots in a private directory, and only VMs with a descriptor
  reach them.
- **Links cannot lead out of a passed directory** (`RESOLVE_BENEATH`). Snapshots are untrusted, and
  a link with `..` would not stop at the root directory of a jail.
- **Kiln closes the directory before the restore returns.** An open directory outside the jail would
  let a compromised VM process leave the jail. The guest does not run before that.
- **The connection to a memory server** is a connected Unix socket of the type `SOCK_SEQPACKET`.
  Any other file is refused before the first message.
- **A disk with a persistent overlay is refused,** if the snapshot contains the disk. Its files
  become layers of the overlay, and a later `kiln start` could not find them.

**Update of 28 December 2026.** Snapshots with disks can be passed to a jailed Kiln, also for a
persistent overlay ([0231](0231-snapshots-with-disks-as-open-files.md)). The last point above and
the second limit below no longer apply.

**Update of 28 December 2026.** Each file of a snapshot can also be passed by itself
([0240](0240-snapshots-as-single-open-files.md)). The first rejected alternative and the first limit
below no longer apply.

**Rejected.**

- *One descriptor for each file of the snapshot*, as for the creation of a snapshot. The VM process
  would then need no permission to read the files. However, it needs a new document with the files
  of each snapshot of the chain, in the API and in all SDKs.
- *Links that are resolved inside the directory* (`RESOLVE_IN_ROOT`). A link to an absolute path
  would silently refer to another file than the author of the link intended.

**Known limits.**

- The files must be readable by the user of the VM process. A snapshot from `kiln snapshot create`
  is readable only by its owner.
- The files of disks are opened again through `/proc`, so a snapshot with disks cannot be passed to
  a jailed Kiln. Its directory must be in the root directory of the jail, as before.

**Proof.** Tests restore a chain of two snapshots with a disk from two descriptors, and check that
no directory stays open. A jailed VM continues from a snapshot in a directory that its user cannot
reach. A guest reads its memory from a server behind a socket pair. All of them ran on an Intel
Pentium J5040 server.
