# 0236: Disk layers from a disk server

**Context.** A VM can start on a host without its disk image, which a disk server provides on demand
([0158](0158-disk-server-protocol.md)). A restore can also do without the file `memory`, with a
memory server. The files of the disks in a snapshot and the `layers` of a spec still had to be
complete on the host before the start of the VM. A platform that keeps snapshots in object storage
therefore had to download all disk writes of the guest first, although the guest might read only a
few of them.

**Choice.** A disk server can provide each layer. The file of a disk in a snapshot is a layer
([0066](0066-disks-in-snapshots.md)), so one mechanism covers the files of a snapshot and the
layers of forks.

- **The protocol stays at version 1.** Its "disk" is the file of the layer, with the header and the
  map. Kiln opens one connection for each layer. The server stores the files as they are, and needs
  no knowledge of the overlay format.
- **The spec names one server for each disk:** `layer_server`, with `socket`, `timeout_ms` and
  `on_timeout`. An entry `SOCKET/IMAGE` of `layers` is an image of this server. The entries remain
  strings, so existing clients can read the spec. Local and served layers can be mixed.
- **A restore names the server once:** `snapshot.disk_server`, or `--disk-server`. The file of the
  disk `root` in the snapshot `ID` is the image `ID/disk-root`. The directories of the snapshot and
  its parents then need no files of disks. The server replaces the `layer_server` of each disk in
  the snapshot. Layers from an earlier server keep the names of their images.
- **The files become `layers` in the spec** of the restored VM. Every later operation refers to them
  by name, and needs only the data that the guest reads.
- **Kiln fetches the header and the map of each layer before the VM exists.** They are 8 KiB for a
  disk of up to 16 MiB, and 4 KiB more for each further 16 MiB, rounded up to whole pieces. The
  connection and each of the two reads have the limit `timeout_ms`, and the restore fails with
  `KILN-E0423` after it. The data follows when the guest reads it.

The operations of the VM behave as follows:

| Operation | Behaviour |
|---|---|
| Interruption of the connection | As for a served image: Kiln connects again, and only reads of missing pieces wait. After `timeout_ms`, `on_timeout` applies |
| Snapshot | Contains only the writes since the restore. Its spec refers to the served layers, so a restore needs the server too |
| Fork | The child shares the cache files and the record of ready pieces, and has its own connections |
| `kiln start` | Connects to the server again. A disk with a temporary overlay starts with its content from the snapshot, as after a merge ([0230](0230-merge-of-layers-without-a-path.md)) |
| Migration | The destination connects to the socket at the same path, or at that in the overrides |

**Verification.** The header and the map are untrusted, like those of a local layer. Kiln checks
them completely before it uses them. The IDs of the layers must form a chain, and the size of the
image must match. The data has no checksum, in a local file or from a server. The server can
therefore change the content of the disk, but not reach the host beyond it. This is the same trust
as in the server of an image.

**Rejected.**

- *Whole disks from the server,* which would merge the layers itself. It works today without a
  change of Kiln, but every author of a server would have to implement the overlay format, and the
  cache file could not be shared between snapshots with a common parent.
- *Objects in `layers`,* such as `{ "image": "first" }`. The SDKs and other clients expect strings,
  and could no longer read the spec of a VM.
- *A server for each layer.* The snapshots of a chain are usually in one store, and one server can
  route the names to several.
- *Files of a snapshot that stay out of the spec,* as in a restore from a directory. The next
  snapshot would have to contain their data, and thus fetch it completely.
- *Checksums of the pieces.* The snapshot format has none for disks and memory. A server that
  verifies its chunks against their digests protects against errors of the store.

**Known limits.**

- Each layer uses one connection and one thread. The layers are opened one after the other.
- Each restore from a server adds the files of the snapshot to `layers`, which can have 16 entries.
  `kiln disk merge` can merge the files in the store. It cannot merge served layers.
- The connection cannot be an open file of the client. The socket must be a path.
- A disk with `layers` still cannot be added to a running VM.
- A stream contains its disks, so a restore from a stream refuses a disk server.

**Tests.** The tests of `kiln-block` compare the requested pieces with those that the guest needs,
and cover a snapshot, a fork and unusable layers. A test with a Linux guest restores a chain of two
snapshots whose files are only on the server, saves the VM again, and restores this snapshot from a
server at another path. A test of the command line restores and forks a confined VM.
