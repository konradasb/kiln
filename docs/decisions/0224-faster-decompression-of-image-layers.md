# 0224: Faster decompression of image layers

**Context.** `kiln run IMAGE` converts the image to a disk at its first use
([0200](0200-oci-images.md)). Each layer passes through three threads: the digest of the file, the
decompression, and the files with the writes to the disk. The slowest thread determines the time.

For the layers of `golang:1.27` (309 MB compressed with gzip, 928 MB without compression), the steps
need this CPU time in total:

| Thread | Step | Time |
|---|---|---:|
| 1 | SHA-256 of the compressed layer | 0.13 s |
| 2 | gzip, with `miniz_oxide` | 1.76 s |
| 2 | CRC-32 of the content | 0.13 s |
| 3 | tar, tree of files, search for zeros | 0.27 s |
| 3 | writes to a tmpfs | 0.27 s |

The other threads therefore wait for the decompression most of the time. Faster digests, tar parsing
or writes would not shorten the conversion.

**Choice.** `zlib-rs` decompresses gzip layers, instead of `miniz_oxide`. It is a Rust
implementation of zlib that uses the vector instructions of the CPU, and needs 1.22 s for the same
layers. It also writes directly to the chunk for the next thread. `miniz_oxide` needed a window of
its own, from which the content was copied.

| Image | `miniz_oxide` | `zlib-rs` | Difference |
|---|---:|---:|---:|
| `golang:1.27` | 1.82 s | 1.35 s | −26% |
| `python:3.13` | 2.39 s | 1.65 s | −31% |

- **The disks are identical**, so the version of the format does not change. The digests of the
  disks of `alpine:latest`, `golang:1.27` and `python:3.13` are equal before and after the change. A
  test converts images without compression, with several levels of gzip, with many gzip members and
  with zstd, and compares the disks.
- **The memory of a conversion has the same limits.** The two queues between the threads contain
  about 3 MiB, whatever the image contains. The process has a limit of 2 GiB. The peak for
  `golang:1.27` is 11 MiB before and after the change.
- **`zlib-rs` contains unsafe code**, unlike `miniz_oxide`. Layers are decompressed only in the
  confined process, which already relies on this for `ruzstd`. It needs the same system calls as
  before.
- **`miniz_oxide` stays for kernels and disk images** ([0191](0191-compressed-aarch64-kernels.md)),
  which are decompressed outside this process.
- **Kiln still parses the gzip header and verifies the checksum**, so that data with several members
  and damaged data behave as before.

**Program size.** A small program with the conversion grows by 47 KiB for aarch64 and by 61 KiB for
x86-64. The release program was not measured.

**Rejected.**

- *Decompression of the next layer ahead of time.* A prototype with `zlib-rs` kept a bounded part of
  the next layer in memory. It is faster, but the additional memory exists for every image, and a
  zstd window of up to 128 MiB would exist twice. The numbers are from another series than those
  above:

  | Content ahead | `golang:1.27` | `python:3.13` | Peak memory |
  |---|---:|---:|---:|
  | none | 1.23 s | 1.73 s | 11 MiB |
  | 16 MiB | 1.12 s | 1.47 s | 43 MiB |
  | 64 MiB | 1.01 s | 1.47 s | 140 MiB |

- *A temporary file for the next layers.* The content would be written twice. The position of a file
  on the disk depends on all files before it, so the content cannot go to its final place earlier.
- *Conversion during the download.* The time of the conversion would disappear behind that of a slow
  download. The confined process would have to follow files that another process is still writing,
  and to handle interrupted downloads. This was not measured: it remains possible if the first start
  has to become faster.
- *No CRC-32.* The digest already covers the content, but Docker refuses a layer with a wrong
  checksum too, and the checksum takes less than a tenth of the time of its thread.

**Evidence.** All times are medians in a Linux VM with 10 CPUs on an Apple M4 that also ran other
work, with all files in a tmpfs and release builds for aarch64. The steps were measured in 11 runs,
the first comparison in 15 and the prototype in 11, and the variants of each comparison took turns.
The effect on x86-64 was not measured.
