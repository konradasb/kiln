# kiln-compressed-kernel

Decoder for the compressed aarch64 kernels of Linux distributions.

**Used by** `kiln-boot` on aarch64, and `kiln kernel decompress` on all platforms · **No `unsafe`**

## The problem

A direct boot on aarch64 needs an uncompressed kernel in the format `Image`. Most distributions
compress this file, and wrap it in one or two EFI programs. Their kernels therefore did not boot
without a manual step.

This crate finds the kernel in such a file, and decompresses it directly into the guest memory. The
kernel of Fedora 44 has a size of 17.7 MB compressed and 80.3 MB decompressed. Its decompression
takes 174 ms on an Apple M4 ([times](#times)).

## Background: how distributions ship their kernels

The *EFI stub* turns a kernel into a program that UEFI firmware can start. A compressed kernel is
not such a program, so Linux adds a small one that decompresses it. This format is called *EFI
zboot*. Its header contains the position and the format of the compressed data:

```text
offset 0        4        8         12       24            56
       ┌────────┬────────┬─────────┬────────┬─────────────┬─────────┬─────────────────┐
       │ "MZ"   │ "zimg" │ offset  │ size   │ "gzip" or   │ …       │ compressed      │
       │        │        │ of data │ of data│ "zstd"      │         │ data            │
       └────────┴────────┴─────────┴────────┴─────────────┴─────────┴─────────────────┘
```

| Distribution | File |
|---|---|
| Debian 13 (cloud kernel) | uncompressed `Image` |
| Ubuntu 24.04 | gzip |
| Rocky Linux 9 and 10, Alpine Linux 3.25, Amazon Linux 2023 | EFI zboot with gzip |
| Fedora 44 | EFI zboot with Zstandard |
| Ubuntu 26.04 | EFI zboot with Zstandard, in the section `.linux` of another EFI program |

The outer program of Ubuntu 26.04 selects a device tree for the machine. *Unified kernel images*,
which also contain an initramfs and a command line, have the same section. The crate
[`kiln-unified-kernel`](../kiln-unified-kernel/README.md) finds it.

**Both compression formats** replace repeated data with references to earlier output. The distance
of such a reference is limited by the *window*: 32 KiB for gzip, and 128 MiB for the Zstandard files
above. A decoder must be able to read this amount of its earlier output.

## How it works

```mermaid
flowchart LR
    file["file"] --> section["section .linux<br>(optional)"]
    section --> zboot["EFI zboot<br>(optional)"]
    zboot --> decoder["gzip or<br>Zstandard"]
    decoder -->|write| memory["guest memory"]
    memory -->|"earlier output"| decoder
```

- **`find` locates the kernel.** The layers have a fixed order and each occurs at most once, so a
  file cannot cause a recursion. A file without compression is returned as `Kernel::Image`.
- **`CompressedKernel::header` decodes the first block.** The header of the kernel contains its size
  in memory. The caller needs this size to place the kernel, before it decodes the rest.
- **`CompressedKernel::decode` writes to a `Destination`,** usually the guest memory. The Zstandard
  decoder reads its earlier output from there, so the process never contains a window of 128 MiB.
- **`Kernel::to_image` returns the kernel in a vector,** for `kiln kernel decompress`. Its caller
  sets the limit of the output.
- **Zeros are not written.** New guest memory is already zeroed. The host allocates no memory for a
  block that consists of zeros.

The Zstandard decoder is part of this crate, because existing ones keep the window in memory of
their own. The gzip decoder is [`miniz_oxide`](https://docs.rs/miniz_oxide), which also contains no
`unsafe`.

## Limits

The file is untrusted. A small file can describe a very large output, so everything is limited:

| | Limit |
|---|---|
| Output | the size in the header of the kernel, which must fit in the RAM. For `kiln kernel decompress`: 1 GiB |
| Compressed data | the limit of the output plus 64 KiB |
| Compressed data for the header | 256 KiB |
| Block of a Zstandard frame | 128 KiB, as in the specification |
| Memory of the decoder | constant, and independent of the window that the file declares |

## Times

Medians of 11 runs with their ranges, from the page cache to a buffer, on one core of an Apple M4
with macOS 26. Other programs used the machine at the same time.

| Kernel | Format | Compressed | Decompressed | Time |
|---|---|---:|---:|---:|
| Alpine Linux 3.25 | gzip | 11.1 MB | 38.2 MB | 60 ms (60 to 76) |
| Amazon Linux 2023 | gzip | 11.9 MB | 52.4 MB | 66 ms (66 to 67) |
| Rocky Linux 9 | gzip | 13.6 MB | 54.2 MB | 75 ms (75 to 76) |
| Rocky Linux 10 | gzip | 14.9 MB | 57.9 MB | 82 ms (82 to 83) |
| Ubuntu 24.04 | gzip | 18.7 MB | 59.3 MB | 105 ms (105 to 109) |
| Fedora 44 | Zstandard | 17.7 MB | 80.3 MB | 174 ms (171 to 180) |
| Ubuntu 26.04 | Zstandard | 23.9 MB | 72.8 MB | 175 ms (172 to 180) |

The guest starts only after the decompression. Decompress a kernel once with
`kiln kernel decompress` if the boot time matters ([instructions](../../docs/guest-distributions.md#decompression-of-a-kernel)).

## How it fails

- **The compression is not supported,** for example `xz` or `lzma`. The error names the format.
  Linux 6.13 and later offers only gzip and Zstandard for EFI zboot.
- **The data is damaged.** Both formats contain a checksum of the output. The guest does not start.
- **The file consists of several compressed files.** Programs such as `bgzip` split their input, and
  concatenate the compressed parts. No distribution does this, so the decoder accepts only one part.
- **The kernel is larger than its header says.** The decoder stops at the limit.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 load aarch64 kernels with the crate `linux-loader`
0.14.0. It accepts only an uncompressed `Image`.

## Code map

| File | Contents |
|---|---|
| `container.rs` | the search for the kernel in its file |
| `image.rs` | the uncompressed kernel in memory |
| `output.rs` | `Destination`, and the limit of the output |
| `gzip.rs` | the format gzip |
| `zstandard.rs`, `zstandard/block.rs` | frames and blocks of Zstandard |
| `zstandard/literals.rs`, `zstandard/huffman.rs` | literals, and their Huffman codes |
| `zstandard/sequences.rs`, `zstandard/state_table.rs` | references to earlier output, and their entropy codes (FSE) |
| `zstandard/bits.rs` | the bit stream, which is read backwards |
| `zstandard/checksum.rs` | XXH64 |
| `files.rs` | creates files with a kernel, for tests |

## Tests

```bash
cargo test -p kiln-compressed-kernel
```

- The unit tests decode files of the reference implementation of Zstandard, and compare the output
  with that of the crate `ruzstd`. Property tests decode compressed random data and damaged files.
- The fuzz target `compressed_kernel` decodes arbitrary files, and also compares the output with
  that of `ruzstd`.
- `crates/kiln-vmm/tests/linux_guests/boot_formats.rs` boots Linux from compressed files.
- `cargo xtask distributions` boots the kernels of the distributions.

## Design decisions

- [0191](../../docs/decisions/0191-compressed-aarch64-kernels.md): the decompression in Kiln, and
  the Zstandard decoder
