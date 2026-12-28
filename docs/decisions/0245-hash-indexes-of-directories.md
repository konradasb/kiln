# 0245: Hash indexes of directories in converted images

**Context.** The conversion of a container image writes an ext4 filesystem with the feature
`dir_index` ([0200](0200-oci-images.md)). However, its directories had no hash index (htree). The
kernel creates one only when a directory with a single block grows. In a directory that is already
larger, it searches all blocks for each name that is not in its cache.

The first `stat` of each file took this time on a loop mount of a converted image, without and with
the index of this decision:

| Files in the directory | Without an index, µs | With an index, µs |
|---:|---:|---:|
| 30 | 14.7 | 14.7 |
| 300 | 20.3 | 17.7 |
| 3,000 | 78.7 | 18.4 |
| 30,000 | 651 | 23.3 |

**Choice.** Kiln writes an index for each directory that needs more than one block of 4 KiB.

- **Hash.** `half_md4` with signed bytes, which the superblock already specified for the directories
  that the guest creates. The seed comes from the digest of the image, so the same image still gives
  the same bytes.
- **Order.** The names are sorted by their hashes, and names with equal hashes by their bytes. The
  whole layout is known before the first block is written. The index therefore comes first, and the
  blocks are written in their order, like those of any other file.
- **Free space in the blocks.** A block with names is filled to four fifths, as `e2fsck -D` does by
  default. In a full block, the first new file of the guest would divide the block, which writes two
  blocks and a part of the index.
- **Equal hashes.** The names come from an untrusted image, whose author can choose names with the
  same hash. If they continue in the next block, the lowest bit of its hash in the index is set. The
  kernel then searches this block too.
- **Limits.** A directory stays linear in two cases:
  - It has more than 4,194,304 files. The sorting needs 32 bytes for each file, so its memory is at
    most 128 MiB. The process of the conversion has a limit of 2 GiB.
  - Its names need more than 258,570 blocks, the maximum for an index with two levels. A third level
    needs the feature `large_dir`.
- **Size of the disk.** The size is chosen before the directories are written. The estimate now
  includes the index and the free fifth of the blocks.
- **Version 2 of the format.** The disks differ from those of Kiln 1.0, so their names in the store
  end with `-v2.ext4`.

**Consequences.**

- Existing disks stay in the store and in use. `kiln image pull` and `kiln image import` create a
  new disk. Until the user removes the image, the store contains both.
- A snapshot or an overlay needs the disk with which it was created. If a disk with version 1 was
  removed, only Kiln 1.0 can create it again.
- The order of the names in `readdir` is that of the hashes, as in other ext4 filesystems with large
  directories.
- A guest cannot add files to a directory whose index is full. After the conversion, this requires
  more than three million files with very long names. The kernel has the same limit for the
  directories that a guest creates.

**Rejected.**

- *`e2fsck -D` after the conversion.* The host would need another program, which would also read the
  untrusted filesystem.
- *The feature `large_dir`.* The largest public images have about one million files in all their
  directories together.
- *Full blocks with names.* They would save a fifth of the blocks of large directories, a small part
  of an image.
- *A stable sort by the order in the archive.* The order of the files would change the disk,
  although the merged tree is the same.

**Evidence.** The times are medians of 12 rounds on an Intel Pentium J5040 with Linux 6.12.

- Linux 6.12 found all 51,000 files of the measured image. After it had added 2,000 files to each of
  three directories and removed half of the original ones, `e2fsck -fn` found no error.
- A reader in the tests follows the algorithm of the kernel, and finds every name on every disk that
  the tests check. It has its own implementation of the hash. Both implementations agree with
  `debugfs`.
- A property test uses arbitrary names with few different hashes. Another test contains 30 names of
  255 bytes with the same real hash, which fill more than two blocks.
- `e2fsck -fn` finds no error in directories with one block, with an index of one and two levels,
  and with equal hashes. It does not report a missing bit for equal hashes, but the reader in the
  tests does.
