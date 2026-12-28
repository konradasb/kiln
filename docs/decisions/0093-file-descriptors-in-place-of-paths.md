# 0093: File descriptors in place of paths

**Context.** A platform often runs its VMM without privileges, and opens tap devices, disks and
sockets in a privileged process of its own. The VMM then has to accept open files. Cloud Hypervisor
does so for tap devices, VFIO devices and iommufd, and #7704 asks for the rest. Firecracker's API
accepts none.

**Choice.** `/dev/fd/N` in any path field of a spec, and as the `tap` of a network card, means open
descriptor N itself. Kiln duplicates the descriptor and does not look up the path.

- **No new field.** `/dev/fd/N` is an established convention, is already an absolute path as the API
  requires, and is an invalid interface name. A second field `fd` beside each path would have
  changed every type of every SDK, and allowed specs with both or neither.
- **In the API, the number is only a name.** The client sends the files with the request, in
  ascending order of the numbers. The spec thus already says how many files belong to the request,
  and which. The SDKs send the caller's own descriptors, so `/dev/fd/5` means the same in an SDK as
  in a shell.
- **On the command line, only inherited descriptors count.** Kiln opens its own files with
  `FD_CLOEXEC`, so a wrong number cannot refer to one of them.
- **A restore requires a replacement for every saved descriptor.** The number in the snapshot
  belongs to a process that has ended. If it were kept, a restored guest could write to an unrelated
  file that now has the same number.
- **Disks are reopened through `/proc/self/fd` if possible.** A new open file description has its
  own lock and position. In a jail without `/proc`, Kiln uses the descriptor as it is. The caller
  then shares the lock, so Kiln cannot detect that the caller uses the disk itself. A file is never
  reopened with more access than its descriptor has.
- **Overlays, layers and the directory of a `temporary_overlay` are always reopened**, because Kiln
  needs several open file descriptions of them. They cannot be passed to a jailed Kiln.

**Rejected.**

- *An index into the descriptors sent with the request*, as snapshots use. The SDKs would have to
  rewrite the spec, and the spec in `kiln inspect` would show numbers that the caller never chose.
- *Descriptors in `vsock.host_ports`.* These are addresses that Kiln connects to, not open files.

**Update of 25 December 2026.** The socket of a memory server and the directories of a snapshot can
also be descriptors ([0145](0145-passed-snapshot-directories.md)).

**Update of 28 December 2026.** Overlays, layers and temporary directories can be passed to a jailed
Kiln, and a layer can be a file in a passed directory
([0231](0231-snapshots-with-disks-as-open-files.md)).

**Known limits.**

- `kiln start` needs the descriptors again, because the previous process took them with it.
- `kiln exec` and `kiln cp` cannot reach the agent through a passed vsock socket, whose path Kiln
  does not know. `kiln logs` cannot read a passed console log.
- The MTU of a tap device in another network namespace cannot be read. Kiln assumes 1500 bytes.
