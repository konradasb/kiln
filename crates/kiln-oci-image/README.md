# kiln-oci-image

Conversion of OCI container images to ext4 filesystems, which guests use as root disks.

**Used by** `kiln-image-store`, `kiln-registry`, `kiln-command-line` · **Runs on** Linux and macOS ·
**No `unsafe`**

## The problem

Most software for servers is published as a container image. A VM cannot use one directly, because
an image is not a disk: it is a list of compressed tar archives. The usual conversion unpacks the
archives as root, or in a container, and copies the result with `mke2fs -d`. It has three problems:

- **Privileges.** Only root can create files with other owners, and device nodes.
- **Speed.** Each file is written twice: first to a directory, then to the disk.
- **Untrusted files.** The author of an image chooses each path in it. A path such as
  `link/../../etc/passwd` must not lead out of the directory.

This crate reads the archives and writes the filesystem in one pass, without a directory in between.
The conversion of `golang:1.27` (309 MB compressed with gzip) takes 1.33 s. `tar`, `gzip -d` and
`mke2fs -d` take 6.1 s together. The numbers are medians of 11 runs in a Linux VM on an Apple M4,
which also ran other work, with all files in a tmpfs and `mke2fs` 1.47.4.

## Background: container images

An image consists of *blobs*, each of which has the SHA-256 digest of its content as its name:

```text
 index                 manifest               blobs
┌──────────────────┐  ┌───────────────────┐  ┌──────────────────────────────┐
│ linux/amd64 ─────┼─►│ configuration ────┼─►│ command, environment, user … │
│ linux/arm64      │  │ layer 1 ──────────┼─►│ tar archive, compressed      │
└──────────────────┘  │ layer 2 ──────────┼─►│ tar archive, compressed      │
                      └───────────────────┘  └──────────────────────────────┘
```

- **A layer contains the changes to the layers below it.** A file in a layer replaces the file with
  the same path.
- **A whiteout removes a file.** The empty file `etc/.wh.motd` removes `etc/motd` of the layers
  below. The file `etc/.wh..wh..opq` removes everything in `etc`.
- **An OCI layout** is a directory or a tar archive with an index and blobs. `skopeo copy` and
  recent versions of `docker save` create this format.
- **Older versions of `docker save`** create a tar archive with a file `manifest.json` instead. It
  contains digests only of the layers without compression.

## Background: ext4

An ext4 filesystem consists of blocks of 4 KiB in *groups* of 128 MiB. Each file has an *inode* with
its properties and the location of its content. The location is a list of *extents*, which are
contiguous ranges of blocks. Each group has a table of inodes, and bitmaps of its used blocks and
inodes. With the feature `flex_bg`, these structures can be anywhere on the disk.

A directory is a file with a list of names and the numbers of their inodes. A large directory also
has a *hash index* (htree). This is a tree that leads from the hash of a name to the block with the
name, so that the kernel does not search all blocks.

## How it works

```mermaid
flowchart LR
    blob["layer"] --> digest["digest<br>(thread 1)"]
    digest --> decompression["decompression<br>(thread 2)"]
    decompression --> tar["TarReader<br>(thread 3)"]
    tar -->|"names, properties"| tree["FileTree<br>in memory"]
    tar -->|"content"| disk["disk file"]
    tree -->|"directories, inodes, bitmaps,<br>after the last layer"| disk
```

1. **The layers are read from the lowest to the highest.** The content of each file goes directly to
   the next free blocks of the disk. The name, the properties and the extents go to a tree in
   memory.
2. **A later layer changes the tree.** The blocks of a removed file become free. They are used again
   only when the maximum size of the disk is reached, so files are contiguous. At the end, the
   content of the free blocks is removed from the disk file.
3. **The structures of the filesystem follow the content.** Only now is the number of files known,
   from which the size of the disk and the number of its inodes result.

Memory therefore depends on the number of files, and not on their size. The conversion of
`golang:1.27` (36,785 files, 970 MiB) needs 11 MiB.

### Speed

The decompression is the slowest step for gzip layers, and determines the time of a conversion.
`zlib-rs` decompresses them, which made the conversion of `golang:1.27` 26% faster than with
`miniz_oxide` ([0224](../../docs/decisions/0224-faster-decompression-of-image-layers.md)).

The queues between the threads contain about 3 MiB. The next layer starts only after the previous
one, so the memory does not depend on the number or the size of the layers.

### Properties of the disk

| Property | Value |
|---|---|
| Features | extents, 64-bit block numbers, flexible groups, a journal, checksums of all metadata |
| Size | the content, 8 GiB of free space by default, and the structures |
| Storage on the host | the content; blocks with zeros are holes in the file |
| Inodes | one for each 16 KiB, or twice the number of files if that is more |
| Unused groups, except the first and the last | marked as uninitialized, so neither Kiln nor the guest writes their bitmaps |
| UUID | derived from the digest of the image |

The same image and settings always give the same bytes. `FORMAT_VERSION` changes when a new version
of this crate writes another disk for the same image.

The disk has no `lost+found`, which `e2fsck` creates when it needs the directory.

### Large directories

A directory that needs more than one block of 4 KiB gets a hash index. The kernel would create one
only when a directory with a single block grows, and not for a directory that is already larger. On
an Intel Pentium J5040, the first `stat` of a file in a directory with 30,000 files takes 651 µs
without an index, and 23 µs with it
([0245](../../docs/decisions/0245-hash-indexes-of-directories.md)).

- **The layout is determined before the first block is written.** The names are sorted by their
  hashes and divided into blocks. The index comes first, and its size follows from the number of
  blocks.
- **A fifth of each block stays free**, so that a new file in the guest does not divide a block.
- **Names with equal hashes can fill several blocks.** A bit in the index tells the kernel to search
  the next block too.
- **A directory with more than 4,194,304 files has no index**, which limits the memory for the
  sorting to 128 MiB. The same applies to a directory with more than 258,570 blocks of names,
  because the index has at most two levels.

### Paths in an image

No path is used on the host. The tree resolves each path in memory, and a symbolic link leads to
another file in the tree. The parent of the root directory is the root directory. As in Docker, a
file replaces a symbolic link with the same path, and is not written to its target.

### Contents of a layer

| Content | Support |
|---|---|
| gzip, zstd, no compression | yes, detected by the first bytes |
| Files, directories, hard and symbolic links, devices, named pipes | yes |
| Formats of long names and large numbers: pax, GNU | yes |
| Sparse files: GNU, pax versions 0.0, 0.1 and 1.0 | yes, with holes on the disk |
| Times with nanoseconds, before 1970 and after 2038 | yes |
| Extended attributes `user.*`, `trusted.*`, `security.*`, POSIX ACLs | yes, up to one block for each file |
| Other extended attributes | ignored |
| Encrypted layers, bzip2, xz | refused |

## How it fails

| Case | Result |
|---|---|
| The image does not support the architecture of the host | An error with the supported platforms |
| The archive contains several images | An error with their names; `Selection` contains the choice |
| A blob does not have the content of its digest | An error with both digests |
| A layer is not a valid archive | An error with the number of the layer, and the path of the file |
| The whole archive is compressed (`image.tar.gz`) | An error; `decompress` creates a file that can be read |
| The content does not fit on a disk with the maximum size | An error |

The digest of a layer is known only after its last byte. An incorrect layer is therefore unpacked
first, and refused afterwards. After any error, the disk file is incomplete and must be deleted.

An image cannot use unlimited resources: `limits.rs` contains the maximum number of layers (500),
the size of a document (4 MiB) and the memory for all files (1 GiB). A decompressed layer can be at
most as large as the largest disk, 1 TiB by default. The paths of all files together can follow at
most 256 MiB of symbolic links, which limits the time for the resolution of paths.

An archive with images can contain at most 100,000 files, whose paths have at most 32 MiB in total,
and at most 1,000 images. Only the configuration of the selected image is read.

## Compared with Firecracker and Cloud Hypervisor

**Firecracker 1.19.0** and **Cloud Hypervisor 55.0** have no support for container images. Their
users create a disk with other programs, or use a project such as Kata Containers.

## Code map

| File | Contents |
|---|---|
| `conversion.rs` | `write_disk`: the threads, and the order of the steps |
| `image.rs`, `documents.rs`, `manifest_document.rs`, `architecture.rs` | the choice of an image, and its JSON documents |
| `layout_directory.rs`, `image_archive.rs`, `blob_source.rs` | the places that contain images |
| `reference.rs` | the names of images, such as `docker.io/library/alpine:latest` |
| `digest.rs`, `read_ahead.rs` | digests, and a reader in a thread of its own |
| `compression.rs`, `compression/` | gzip and zstd |
| `tar.rs`, `tar/` | the reader of tar archives |
| `layer.rs` | the effect of a layer: files and whiteouts |
| `file_tree.rs`, `file_tree/` | the merged files, the resolution of paths, and the removal of files |
| `ext4.rs` | `Volume`: a filesystem that is being written |
| `ext4/block_allocator.rs`, `ext4/file_content.rs`, `ext4/disk_file.rs` | the content of files |
| `ext4/metadata.rs`, `ext4/geometry.rs`, `ext4/inode_numbering.rs` | the last step: the size of the disk, inodes and groups |
| `ext4/metadata/layout.rs` | the positions of the bitmaps, the tables of inodes and the journal |
| `ext4/metadata/directories.rs`, `ext4/directory.rs` | directories |
| `ext4/directory_index.rs`, `ext4/name_hash.rs` | the hash index of a directory, and the hash of a name |
| `ext4/*.rs` | one structure of ext4 each |
| `limits.rs`, `error.rs` | limits and errors |
| `verification.rs`, `verification/` | a checker for disks and a writer of archives, only for tests |

## Tests

```bash
cargo test -p kiln-oci-image
```

- `verification/disk_check.rs` is a separate reader of ext4. It checks all checksums, bitmaps and
  counters, and that no block belongs to two files. It finds each name in an index like the kernel.
  Every test of a conversion uses it.
- `ext4/directory_index/tests.rs` is a property test of the index with many equal hashes.
  `tests/directories.rs` converts directories of all sizes, and contains 30 names with the same real
  hash.
- `tests/model.rs` is a property test. It compares random layers with a simple model of their
  effect.
- `tests/damage.rs` modifies archives at random. Each is refused, or gives a correct disk.
- `tests/format_version.rs` fails if the disks change and the version of the format does not. It
  also checks that the compression of the layers does not change the disk.
- `tests/reference_tools.rs` runs `e2fsck`, and is skipped without this program.
- The fuzz target `oci_image` creates layers and archives, and modifies them.

## Design decisions

- [0200](../../docs/decisions/0200-oci-images.md): images as ext4 disks, and rejected alternatives
- [0224](../../docs/decisions/0224-faster-decompression-of-image-layers.md): `zlib-rs` for gzip
  layers, and why the next layer is not decompressed ahead of time
- [0245](../../docs/decisions/0245-hash-indexes-of-directories.md): hash indexes of directories
