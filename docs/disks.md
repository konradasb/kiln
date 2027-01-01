# Disks

A disk of a VM is an image file or a block device of the host. The guest sees a virtio block device:
the first disk is `/dev/vda`, and contains the root file system by default.

```toml
[[disks]]
path = "rootfs.ext4"
overlay = "web.overlay"

[[disks]]
path = "/dev/nbd0"
read_only = true
```

## Configuration

Each `[[disks]]` table adds a disk. On the command line, `--disk rootfs.ext4` adds a disk, and
`--disk path=rootfs.ext4,overlay=web.overlay` sets more fields.

The reference lists the [fields of a disk](vm.schema.json#disks).

A disk can also be [added to a running VM](hotplug.md#adding-a-disk) and removed from it.

## Behaviour

- **The format is `raw`** unless `format` says otherwise, and never guessed from the contents. A
  guest could otherwise write a qcow2 header to its raw disk and make Kiln open any host file at the
  next start. [Image formats](#image-formats) describes the other formats.
- **Kiln locks each image.** Two VMs can use one image if both only read it. A VM that writes to an
  image has exclusive use of it ([KILN-E0403](errors.md#kiln-e0403)).
- **A guest flush reaches the storage.** Data that the guest has flushed survives a crash of the
  guest, of Kiln and of the host. A `temporary_overlay` is the exception, because it is deleted with
  its VM.

## Image formats

A disk can use a qcow2 image, for example a cloud image of a distribution, or a VHD, VHDX or VMDK
image. The image stays unchanged, and an [overlay](#overlays) receives the writes of the guest:

```console
$ kiln run --kernel vmlinux --disk path=debian.qcow2,format=qcow2,overlay=web.overlay
```

- **The guest cannot write to the image itself.** The disk requires an `overlay`, a
  `temporary_overlay` or `read_only`. For a writable disk without an overlay, convert the image to a
  raw one:

  ```console
  $ kiln disk convert debian.qcow2 debian.img --from qcow2
  ```

- **Name every file that the image needs.** An image can refer to other files, such as a backing file,
  and its author chooses the names. Kiln therefore opens only files in `referenced_files`:

  ```toml
  [[disks]]
  path = "web.qcow2"
  format = "qcow2"
  referenced_files = ["debian.qcow2"]
  overlay = "web.overlay"
  ```

  On the command line, `referenced_files` of `--disk` separates several files with `+`. A name in
  the image selects the file with the same file name, in any directory. For a chain, list the files
  of all images. `kiln disk inspect web.qcow2` prints the names in an image. Check that the guest may
  read each of these files.
- **Reads go directly to the image**, as with a raw one. Kiln reads the tables of the image once, at
  the start. They need up to 384 KiB of memory per GiB of the disk with clusters of 64 KiB, and up
  to 896 KiB if the clusters are compressed. The worker thread of the disk decompresses clusters
  when the guest reads them.
- **Not supported:** a [disk server](#disk-servers) with such an image, and `referenced_files` for a
  disk that is [added to a running VM](hotplug.md#adding-a-disk). Snapshots, forks,
  [resizes](#resize) and live migration work as with a raw image.

| Format | Supported | Refused |
|---|---|---|
| `qcow2` | versions 2 and 3; clusters from 512 bytes to 2 MiB; zlib and zstd; zero clusters; extended L2 entries; backing files in the formats raw and qcow2; external data files | encryption; backing files without an explicit format; images that are marked as open or corrupt; unknown incompatible features |
| `vhd` | version 1.0, fixed and dynamic | differencing images |
| `vhdx` | version 1, fixed and dynamic | differencing images; a log with changes; logical sectors of 4096 bytes |
| `vmdk` | `monolithicSparse`, `streamOptimized`, `monolithicFlat`, `twoGbMaxExtentSparse`, `twoGbMaxExtentFlat`, `vmfs` with flat extents | delta disks; sparse extents of ESX; physical disks; extents that are marked as open |

A VMDK image can consist of a small descriptor and one or more files with the extents. `path` is then
the descriptor, and `referenced_files` contains the extents.

An image that Kiln cannot use results in [KILN-E0425](errors.md#kiln-e0425), and the message
contains the reason. Internal snapshots of a qcow2 image are ignored.

## Overlays

An overlay is a file that receives all writes of the guest, while the image stays unchanged. Any
number of VMs can share one image this way:

```console
$ kiln run --kernel vmlinux --disk path=rootfs.ext4,overlay=web.overlay
$ kiln run --kernel vmlinux --disk path=rootfs.ext4,temporary_overlay=/var/tmp
```

| | `overlay` | `temporary_overlay` |
|---|---|---|
| Value | the path of a file, which is created if it does not exist | a directory, on whose file system the data is stored |
| When the VM is removed | the file remains, and another VM can use it | the data is deleted |
| In a snapshot | with `--with-disks`, and always for a [container image](oci-images.md#data-of-a-vm) | always |

A disk with an overlay can be larger than its image, so that each VM has its own amount of free
space:

```console
$ kiln run --kernel vmlinux --disk path=rootfs.ext4,overlay=web.overlay,size=20GiB
```

The part beyond the end of the image initially contains zeros, and occupies no storage. The file
system of the guest still has the size of the image: extend it in the guest, for example with
`resize2fs /dev/vda`. `size` is a minimum. The overlay records the actual size, which can be larger
after a [resize](#resize).

An overlay works only with the image that it was created for. That image must not change, and Kiln
checks only its size. An overlay grows with the data that the guest writes, up to a little more than
the size of the disk. The file system must support sparse files.

A [live migration](migration.md#copied-overlays) can copy an overlay to the other host, which then
needs only the image and the layers.

## Disk servers

A VM can start before the image of its disk is on the host. A disk server, a program of your own,
then fetches each part of the image when the guest first reads it, for example from object storage:

```toml
[[disks]]
path = "/run/disks.sock"
overlay = "web.overlay"
server = { image = "debian-13", timeout_ms = 30000, on_timeout = "fail" }
```

On the command line, `--disk path=/run/disks.sock,overlay=web.overlay,server.image=debian-13` does
the same.

- **`path`** is the Unix socket of the server, which must listen before the VM is created.
- **`image`** is the name of the image. Only the server interprets it.
- **`timeout_ms`** limits each read of the guest that waits for the server. The default is one
  minute.
- **`on_timeout`** is the action after the timeout. `fail` returns an I/O error to the guest, and
  Linux usually remounts the file system read-only. `stop` stops the VM
  ([KILN-E0423](errors.md#kiln-e0423)).

The server writes to a file that it shares with Kiln. All VMs of an image can use the same file, so
the server fetches each part once per host. Kiln reads parts that have arrived directly from the
file, like any other image.

A complete cache file is as fast as a local image. With an empty one, the latency of the store
matters. In a test with 10 ms per fetch, a guest booted in 189 ms, compared with 114 ms from a local
image. When the server prefetched the pieces that an earlier boot had waited for, the guest booted
in 116 ms ([decision 0158](decisions/0158-disk-server-protocol.md) has the conditions).

- **The guest cannot write to the image.** The disk requires an overlay, or `read_only`.
- **The server can restart while VMs run.** Kiln connects again, and only reads of missing parts
  wait.
- **A snapshot or a fork waits for unfinished reads,** up to 5 s. If the server does not respond in
  this time, the operation fails with [KILN-E0903](errors.md#kiln-e0903), and the guest continues.
- **A restored or forked VM has its own connection.** The server must offer the same image.
- **A disk with a server can be [added to a running VM](hotplug.md#adding-a-disk).** The command
  waits for the server, and the VM continues to run in the meantime.

### Layers from a server

A server can also provide `layers`, the read-only overlays between the image and the overlay:

```toml
[[disks]]
path = "debian-13.img"
overlay = "web.overlay"
layers = ["/run/disks.sock/warm"]
layer_server = { socket = "/run/disks.sock", timeout_ms = 30000, on_timeout = "fail" }
```

- **An entry `SOCKET/IMAGE` is an image of the server.** The name of the image is everything after
  the path of the socket, and can contain `/`. All other entries are local files.
- **The image is the file of the layer,** in the [overlay format](overlay-format.md).
- **Kiln fetches the header and the map of each layer before the VM exists.** The data follows when
  the guest reads it.
- **A snapshot does not contain the served layers,** and does not fetch them. It refers to them.
- **`kiln disk merge` refuses a disk with served layers.** Merge the files in the store.

A restore can read [the disks of a snapshot](snapshots.md#disks-from-a-server) in the same way.

### Server libraries

The Go package [diskserver](../sdk/go/diskserver) and the Rust crate
[kiln-content-server](../crates/kiln-content-server/README.md) implement a server. You supply only
the function that fetches a piece. [The disk server protocol](disk-server-protocol.md) describes the
messages, for servers in other languages.

## Resize

`kiln resize` changes the size of a disk while the VM runs:

```console
$ kiln resize web --disk disk0=20GiB
```

- **A disk with an overlay** can grow, but not shrink. The image stays unchanged. The overlay has
  space for a disk of 1 TiB, or of 16 times the initial size if that is more.
- **A disk without an overlay** has the size of its file or block device. Kiln extends a file, if
  the guest can write to it. A block device must already have the requested size, and so must a file
  that is to shrink: Kiln never truncates anything.

Any other request fails with [KILN-E0414](errors.md#kiln-e0414) and changes nothing.

The guest sees the new size at once. Its file system stays unchanged until something in the guest,
such as `resize2fs`, changes it. The current size is in `disks.disk0.size` of `kiln inspect`, beside
the `state`. The spec does not contain it, because the size is that of the file, the device or the
overlay.

## Discard

A guest can return the storage of deleted files to the host, for example with `fstrim`:

```console
$ kiln exec web -- fstrim /
```

- **A disk without an overlay** becomes a sparse file, or the host discards the blocks of the
  device. The storage of a preallocated image is no longer reserved afterwards.
- **An overlay** shrinks by the sectors that the guest had written. The image stays unchanged.

A read-only disk does not support discard, and neither does a host device without support for
zeroing in hardware.

## Queues

A disk has one queue by default. For a guest with several vCPUs, add a queue for each of them, so
that they send requests without waiting for each other:

```toml
[cpu]
count = 4

[[disks]]
path = "data.img"
queues = 4
```

- **`queues`** is from 1 to 64. Linux uses at most one queue for each vCPU.
- **`io.workers`** is independent of it: the maximum number of host threads that serve the queues.
  The default is one thread, which is sufficient for most disks. More threads need free CPUs on the
  host. Without them, the disk becomes slower. A writable disk has threads of its own, unless its
  image or overlay is on a tmpfs, or the disk has [`direct_io`](#direct-io). All other devices share
  threads.
- **The queues share one disk.** Its rate limits apply to all queues together. A flush in one queue
  also covers the completed writes of the others.

The number of queues cannot change in a snapshot, but `io.workers` can.

## Direct I/O

By default, Linux keeps the data of disks in the page cache of the host. Repeated reads are then
fast, but on a host with many VMs, the cache uses all free memory, and a write can wait until Linux
has written the modified pages of other VMs. A disk with `direct_io` bypasses the page cache:

```toml
[[disks]]
path = "rootfs.ext4"
overlay = "web.overlay"
direct_io = true
```

This applies to all files of the disk: the image with its `referenced_files`, the overlay and the
layers. The guest needs no change, and still has its own page cache.

- **When to use it.** Use the option if predictable memory use and latency matter more than fast
  repeated reads. Keep the default for an image that many VMs share: they read it from one copy in
  the page cache.
- **The storage must support direct I/O,** as ext4, XFS and block devices do. A tmpfs does not,
  because its files are in the page cache. The start fails otherwise
  ([KILN-E0401](errors.md#kiln-e0401)). Some file systems accept the option, but still use the page
  cache for a part of the requests, for example btrfs for writes to files with checksums.
- **The size of an image that the guest writes to** must be a multiple of the block size of the
  storage, 512 or 4096 bytes ([KILN-E0414](errors.md#kiln-e0414)). This also applies to a
  [resize](#resize). For a disk that is added to a running VM, the block size is always 4096 bytes.
- **Any request of the guest works.** Requests that are not aligned to the blocks of the storage
  pass through a buffer, with at most 1 MiB for each queue. A write of a part of a block needs an
  additional read. Linux guests rarely send such requests to a file system with blocks of 4 KiB.
- **Flushes remain necessary.** Direct I/O does not empty the volatile cache of a drive.
- **Not available** with a [disk server](#disk-servers), whose files are in the page cache.
- **A snapshot** contains the option. Its files are layers of the restored disk, so they must not be
  on a tmpfs either. To restore it with another setting, use `--disk disk0=direct_io=false`.
- **Forks and added disks.** The new files must be open with `O_DIRECT`, which `kiln` and the SDKs
  do. A client of the API has to do it itself. Kiln then assumes blocks of 4096 bytes, so smaller
  writes need an additional read on every drive.

`kiln disk merge`, `kiln disk convert` and the creation of a snapshot write their output through the
page cache.

[Decision 0238](decisions/0238-direct-io-for-disks.md) contains the reasons for this design.

## Rate limits

```toml
[[disks]]
path = "rootfs.ext4"
rate_limit = { bandwidth = "100MiB", operations = 5000 }
rate_limit_group = "storage"

[rate_limits.storage]
bandwidth = "1GiB"
```

- **Limits are per second and strictly enforced.** Requests over the limit wait in the guest's own
  queue.
- **A burst** is the amount allowed at once after a period below the limit: 100 ms worth by default,
  and never less than 5 ms worth. `bandwidth_burst` and `operations_burst` set another amount.
- **A group** limits several devices together, both disks and network cards. A device in a group is
  bound by its own limit too.
- **Limits can change while the VM runs.** A new limit replaces the old one entirely, and queued
  requests proceed under it at once. An empty limit limits nothing:

  ```console
  $ kiln update web --set disks.disk0.rate_limit.bandwidth=50MiB
  $ kiln update web --set 'disks.disk0.rate_limit={}'
  ```

Network cards have the same limits, as `receive_rate_limit` and `send_rate_limit`. Frames sent by
the guest wait in its queue. Frames for the guest wait on the host, which drops some if there are
too many. [`kiln_disk_throttled_seconds_total`](metrics.md#metric-reference) shows how long a limit
held a disk back.

**A frame counts as one operation before its segmentation.** With segmentation offload, a guest
passes up to 64 KiB of TCP or UDP data in one frame, and the host divides the data into packets. The
guest chooses the size of these packets, so `operations` does not limit the number of packets on the
host network. To limit it, use a policer on the host.

## Failures

A failed read or write of the storage is an I/O error in the guest, and a line in Kiln's log. The VM
continues. [`kiln_disk_failures_total`](metrics.md#metric-reference) counts these errors with the
cause `host`. Invalid requests of the guest have the cause `guest`, and no line in the log.

**A failed flush means lost data.** The host has removed writes from its memory that it could not
store, and does not repeat them. All flushes that were in flight fail. Later snapshots, migrations
and stops of the VM report the error too, until the VM starts again. With an overlay, every later
flush fails as well.

Kiln does not record the error in the image or the overlay. The next start therefore succeeds, even
if the disk lacks data. Do this first:

1. Stop the VM. Do not delete the overlay or the image.
2. Repair the storage, or free space on it. `dmesg` of the host shows its errors.
3. Discard the clean pages of the host's page cache, which can still contain the lost data. The
   guest would read this data until the host evicts the pages. Unmount the file system of the disk
   and mount it again, or run `echo 1 > /proc/sys/vm/drop_caches`.
4. Restore the disk from a [snapshot](snapshots.md) or a backup of before the error. Without one,
   check the file system in the guest, for example with `fsck -f`, before you use its data. The
   journal repairs the structure of the file system, but not the content of files whose `fsync` has
   failed.

## API

`PATCH /v1/vms/{vm}` changes a disk of a running VM. Disks are keyed by their IDs:

| Field | Effect |
|---|---|
| `disks.ID.size` | [Resizes the disk](#resize) |
| `disks.ID.rate_limit` | Replaces the [rate limit](#rate-limits) |
| `rate_limits.NAME` | Replaces the limit of a group |

`PUT` and `DELETE` requests [add and remove disks](hotplug.md#api).

## Internals

[overlay-format.md](overlay-format.md) describes the file of an overlay.

| Crate | Content |
|---|---|
| [`kiln-block`](../crates/kiln-block/README.md) | the virtio-blk device |
| [`kiln-direct-io`](../crates/kiln-direct-io/README.md) | direct I/O: alignment and buffers |
| [`kiln-overlay`](../crates/kiln-overlay/README.md) | the format of overlays |
| [`kiln-image-formats`](../crates/kiln-image-formats/README.md) | images in formats other than raw |
| [`kiln-served-image`](../crates/kiln-served-image/README.md) | images of a disk server |
| [`kiln-disk-protocol`](../crates/kiln-disk-protocol/README.md) | the messages between a VM and a disk server |
| [`kiln-content-server`](../crates/kiln-content-server/README.md) | a library for disk servers |
| [`kiln-rate-limit`](../crates/kiln-rate-limit/README.md) | rate limits |

Decision records:

- [0014](decisions/0014-raw-disks.md): Raw disks
- [0062](decisions/0062-overlays-for-disks.md): Disk overlays
- [0082](decisions/0082-rate-limits.md): Rate limits
- [0085](decisions/0085-disks-that-change-their-size.md): Online disk resizing
- [0120](decisions/0120-disks-larger-than-their-image.md): Disks larger than their image
- [0126](decisions/0126-discard-and-write-zeroes.md): Discard and write-zeroes
- [0127](decisions/0127-several-queues-for-disks.md): Several queues for disks
- [0128](decisions/0128-disk-io-without-io_uring.md): Disk I/O without io_uring
- [0129](decisions/0129-default-io_uring-setup-and-page-cache-for-disks.md): Default io_uring setup, and the page cache for disks
- [0301](decisions/0301-joint-flushes-of-raw-disks.md): Joint flushes of raw disks
- [0238](decisions/0238-direct-io-for-disks.md): Direct I/O for disks
- [0130](decisions/0130-small-disk-writes-in-a-worker-of-the-disk.md): Small disk writes in a worker of the disk
- [0158](decisions/0158-disk-server-protocol.md): Disk server protocol with a shared cache file
- [0228](decisions/0228-hotplug-of-served-disks.md): Hotplug of disks with a disk server
- [0236](decisions/0236-disk-layers-from-a-disk-server.md): Disk layers from a disk server
- [0166](decisions/0166-merged-layers-for-a-running-vm.md): Merged layers for a running VM
- [0230](decisions/0230-merge-of-layers-without-a-path.md): Merge of layers without a path
- [0254](decisions/0254-migration-of-persistent-overlays.md): Migration of persistent overlays
- [0196](decisions/0196-foreign-image-formats.md): Foreign image formats as read-only bases
