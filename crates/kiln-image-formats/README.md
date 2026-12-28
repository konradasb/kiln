# kiln-image-formats

Read-only access to qcow2, VHD, VHDX and VMDK disk images: a map from each sector of the disk to its
position in a file.

**Used by** `kiln-block` and `kiln disk` · **Runs in** the VM process, before its confinement, and
on the worker threads of disks · **No `unsafe`**

## The problem

Distributions publish their cloud images as qcow2, the format of QEMU. Images from Hyper-V and
Azure are VHD or VHDX files, and those from VMware are VMDK files. A guest cannot use such a file as a
raw disk, because the content of its sectors is at arbitrary positions, and can be compressed or in
another file. A reader has three problems:

- **Speed.** Each read of the guest needs the position of its data. A lookup in the file would add
  requests to the storage before the actual one.
- **Untrusted files.** The author of an image chooses each number in it. The format has tables that
  point to tables, compressed data and names of further files. The release notes of Cloud Hypervisor
  list 40 fixes for its image formats
  ([list](../../docs/research/fixed-upstream-bugs.md#disk-image-formats)).
- **System calls.** The process of a VM can open no file after the start of the guest.

This crate reads all metadata once, before the guest runs, and converts it to a compact map. The map
of the 64 MiB root file system of the test guest has 12 entries. For a 16 GiB disk whose clusters
are in random order, it has 262,144 entries (6 MiB), and Kiln reads it in 3.2 ms (median of 20
reads, Apple M4, metadata in the page cache).

## Background: a disk in a qcow2 file

The disk is divided into *clusters*, usually of 64 KiB. The file contains only clusters that were
written, in the order of their first write. A table with two levels contains the position of each
cluster:

```text
 header        level 1 table       level 2 table          clusters
┌───────────┐  ┌──────────────┐   ┌─────────────────┐    ┌───────────┐
│ size      │  │ disk 0 – 512 │   │ cluster 0  ─────┼───►│ 64 KiB    │
│ cluster   │  │   MiB      ──┼──►│ cluster 1: zeros│    ├───────────┤
│ level 1 ──┼─►│ 512 MiB –  ──┼─┐ │ cluster 2  ─────┼───►│ compressed│
│ backing   │  │   1 GiB      │ │ │ cluster 3: none │    └───────────┘
└───────────┘  └──────────────┘ ▼ └────────┬────────┘
                                           └───────► the backing file
```

- **A backing file** contains the clusters that the image lacks. It can be a qcow2 image with its
  own backing file, which makes a *chain*.
- **Compressed clusters** are packed without alignment. A reader has to decompress a whole cluster
  for a single sector.
- **An external data file** contains the clusters if the image consists only of metadata.
- **Extended entries** divide a cluster into 32 subclusters with separate states.

Reference counts, internal snapshots and dirty bitmaps matter only to programs that write to the
image.

**VHD and VHDX** also divide the disk into units, which are called *blocks* and have 512 KiB to
32 MiB. One table contains the position of each block. The structures have checksums.

- **A fixed VHD** is a raw disk with a footer of 512 bytes. A dynamic VHD has a bitmap in front of
  each block, which shows the sectors that were written.
- **VHDX has a log.** A program that changes the tables writes the changes to the log first. After a
  crash, the tables are valid only together with the log.

**VMDK** has a *descriptor*, a text that lists the *extents* of the disk. An extent is a range of
sectors, and usually a file of its own. It is *flat*, which means raw, or *sparse*. A sparse extent
consists of *grains* of 64 KiB, which a table with two levels locates, and which can be compressed.
An image with one sparse extent contains its descriptor.

## How it works

```mermaid
flowchart LR
    image["image"] -->|"tables, once"| builder["MapBuilder"]
    backing["backing files"] -->|"tables, once"| builder
    builder --> map["ImageMap:<br>sorted extents"]
    map -->|"run(sectors)"| device["kiln-block"]
    device -->|"mapped: the same request<br>as for a raw file"| kernel["io_uring"]
    device -->|"compressed"| cache["BlockCache"]
```

- **The map is a sorted list of extents.** An extent is a range of sectors with one location: zeros,
  a position in a file, or a compressed block. Adjacent clusters share an extent, so the size of the
  map depends on the fragmentation of the image, and not on the size of the disk.
- **A chain becomes one map.** The map of the lowest image is computed first, and the images above
  replace parts of it. A read therefore takes the same time for any length of the chain.
- **`ImageMap::run` finds an extent with a binary search,** without a system call. For a mapped
  cluster, the caller submits the same request as for a raw file, with another position. The kernel
  transfers the data directly to the guest.
- **Compressed blocks are decoded by the caller's thread.** `BlockCache` keeps the last blocks: at
  most 2 MiB, or one block if it is larger. A sequential read of the guest therefore decompresses
  each cluster once.

### Memory

An extent needs 24 bytes, and a compressed cluster 32 more. With clusters of 64 KiB, the map needs
the following memory per GiB of the disk. The larger blocks of VHD and VHDX need less.

| Image | Memory per GiB |
|---|---:|
| Contiguous, for example from `qemu-img convert` without `-c` | less than 1 KiB |
| Each cluster separate from the previous one | 384 KiB |
| All clusters compressed | 896 KiB |

The values follow from the sizes of the structures. An image has at most 4,194,304 extents, which
need 96 MiB, or 224 MiB if all of them are compressed. That is enough for 256 GiB in separate
clusters of 64 KiB.

### Files that an image refers to

The names of a backing file, a data file or an extent are in the image, so its author chooses them. This
crate therefore opens no file. The caller passes a list of open files with their paths, and a name
in the image only selects the file in this list with the same file name. Every file must occur
exactly once, so a chain cannot contain a loop.

### Features

**qcow2**

| Feature | Support |
|---|---|
| Versions 2 and 3, clusters from 512 bytes to 2 MiB | yes |
| Clusters compressed with zlib or zstd | yes |
| Clusters with zeros, extended entries with subclusters | yes |
| Backing files in the formats raw and qcow2, external data files | yes, if the caller passes them |
| Backing file without a format in the header | refused, because Kiln never guesses a format |
| Internal snapshots, dirty bitmaps | ignored; the guest sees the current state of the disk |
| Encryption, unknown incompatible features | refused |
| Images that are marked as open for writing or as corrupt | refused |

**VHD and VHDX**

| Feature | Support |
|---|---|
| Fixed and dynamic disks, all block sizes | yes |
| Differencing disks, whose missing blocks are in a parent | refused |
| VHDX with changes in its log | refused, because the tables are out of date |
| VHDX with logical sectors of 4096 bytes | refused, because the partition table has another layout |
| Structures with a wrong checksum | refused, unless VHDX has a valid second copy |

**VMDK**

| Feature | Support |
|---|---|
| Images of the types `monolithicSparse`, `streamOptimized`, `monolithicFlat`, `twoGbMaxExtentSparse`, `twoGbMaxExtentFlat` and `vmfs` | yes; the caller passes extents in separate files |
| Compressed grains, extents and grains with zeros | yes |
| Delta disks, whose missing grains are in a parent | refused |
| Sparse extents of ESX (`VMFSSPARSE`, `SESPARSE`), physical disks | refused |
| Extents that are marked as open for writing | refused |

## How it fails

| Case | Result |
|---|---|
| The file has another format, or an invalid header | An error at the start, which names the format that the file seems to have |
| A table or a cluster is beyond the end of the file | An error at the start |
| The image refers to a file that the caller has not passed | An error at the start, with the name |
| The image was not closed properly by the last writer | An error at the start, with the command for a repair |
| The tables are larger than the limits | An error at the start; `qemu-img convert` writes a more compact image |
| The data of a compressed cluster is invalid | An I/O error for each read of this cluster |
| Another program modifies the image while a VM uses it | The guest reads incorrect data, or gets I/O errors. `kiln-image` locks the file against other VMs, and `qemu-img` uses different locks |

Memory and time are bounded before any allocation: 32 MiB for a level 1 table, 512 MiB for all level
2 tables of a chain, which are read one at a time, 4,194,304 blocks of a VHD or VHDX image, 512 MiB
for the tables of a VMDK image, 64 KiB for its descriptor, 64 files, and the number of extents. A
block of a VHDX image that overlaps with a table is refused. A decoder never writes more than one
cluster, and the window of a zstd frame is at most 8 MiB.

## Compared with Firecracker and Cloud Hypervisor

- **Firecracker 1.19.0** supports only raw images.
- **Cloud Hypervisor 55.0** reads and writes qcow2. It keeps the tables in a cache and reads them
  from the file while the guest runs. It opens the backing files that the image names, if the user
  sets `backing_files=on`. It also supports fixed VHD images, VHDX images without changes in their
  log, and flat VMDK images.

## Code map

| File | Contents |
|---|---|
| `image_map.rs` | `ImageMap`: the finished map, and the search in it |
| `map_builder.rs` | the construction of a map from adjacent clusters, and the merge of a chain |
| `format.rs` | `ImageFormat`, and `ImageOutline`, the properties in a header |
| `qcow2.rs`, `qcow2/header.rs`, `qcow2/cluster_entry.rs` | the qcow2 format |
| `vhd.rs` | the VHD format |
| `vhdx.rs`, `vhdx/header.rs`, `vhdx/metadata.rs` | the VHDX format |
| `vmdk.rs`, `vmdk/descriptor.rs`, `vmdk/sparse.rs` | the VMDK format |
| `references.rs` | the files that an image may refer to |
| `source_file.rs` | reads of metadata within the bounds of a file |
| `block.rs`, `block_cache.rs` | compressed clusters, and the last decoded ones |
| `conversion.rs` | the conversion to a raw file |
| `error.rs` | the errors |
| `writer.rs`, `writer/` | writers of images, only for tests |

## Tests

```bash
cargo test -p kiln-image-formats
```

- `tests/qcow2.rs`, `tests/vhd.rs`, `tests/vhdx.rs` and `tests/vmdk.rs` check each feature, and each
  class of invalid image.
- `tests/qcow2_model.rs`, `tests/block_model.rs` and `tests/vmdk_model.rs` are property tests. They
  write images with random content, and compare the disk with an array in memory.
- `tests/qemu_images.rs` reads images that `qemu-img` has written, and is skipped without this
  program.
- The fuzz targets `qcow2`, `vhd`, `vhdx` and `vmdk` modify valid images, and read the accepted ones.
- `crates/kiln-block/src/tests/formatted_images.rs` contains tests with a simulated guest driver,
  and `crates/kiln-vmm/tests/linux_guests/qcow2_images.rs` with Linux guests.

## Design decisions

- [0196](../../docs/decisions/0196-foreign-image-formats.md): images only as a base, the rule for
  referenced files, and rejected alternatives
- [0238](../../docs/decisions/0238-direct-io-for-disks.md): reads without the page cache of the host
