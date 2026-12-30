# kiln-crc32c

CRC-32C, the checksum of ext4 and VHDX metadata.

**Used by** `kiln-image-formats` and `kiln-oci-image` · **Any operating system** · **No `unsafe`**

## The problem

Kiln writes ext4 filesystems from [container images](../kiln-oci-image/README.md), and reads
[VHDX images](../kiln-image-formats/README.md). Both formats protect their metadata with CRC-32C.
Linux refuses to use an ext4 structure with a wrong checksum.

The conversion of a container image computes the checksum of each inode and each directory. The
usual implementation with one table processes one byte at a time, at 550 MiB/s on one core of an
Apple M4. The implementation in this crate reaches 1,600 MiB/s. Both are medians of 9 runs over
1 GiB in blocks of 64 KiB, in a separate program with `opt-level = "z"`, which the release profile
sets for this crate.

## Background: CRC-32C

A CRC is the remainder of a division, with the data as a long polynomial. CRC-32C uses the
polynomial of Castagnoli. gzip and the [snapshots](../../docs/snapshot-format.md) of Kiln use
another polynomial, and the crate `crc32fast` computes only that one.

## How it works

- **Eight tables** contain the remainder of each byte that is followed by zero to seven zeros. The
  sum of eight entries is the remainder of eight bytes. The compiler computes the tables, which have
  8 KiB in total.
- **`crc32c`** returns the checksum of the common definition, which VHDX uses. It starts with an
  inversion and ends with one.
- **`continue_crc32c`** continues a checksum without inversions, like the function `crc32c` of
  Linux. ext4 stores its results. Most checksums of ext4 begin with the ID of the filesystem or the
  number of an inode.

x86-64 and aarch64 CPUs have instructions for CRC-32C. Their use requires `unsafe` code, and no
guest waits for this checksum.

## Compared with Firecracker and Cloud Hypervisor

Cloud Hypervisor 55.0 uses the crate `crc-any` for its VHDX images. Firecracker 1.19.0 supports
only raw images, and does not need this checksum.

## Tests

```bash
cargo test -p kiln-crc32c
```

The tests use the known checksums of short inputs. The tests of `kiln-oci-image` and
`kiln-image-formats` check the checksums of whole images, those of ext4 with a separate
implementation.
