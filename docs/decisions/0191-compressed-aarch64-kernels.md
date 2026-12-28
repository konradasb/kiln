# 0191: Compressed aarch64 kernels

**Context.** Linux on aarch64 has a single format for direct boot, the uncompressed `Image`
([0114](0114-aarch64-direct-boot.md)). Of eight distributions, only Debian 13 ships it. The others
compress the kernel with gzip or Zstandard, and most wrap it in the EFI program *zboot*. Ubuntu
26.04 adds another EFI program around it. Kiln rejected these files, so a user had to decompress
them first, with a different command for each distribution. Firecracker 1.19.0 and Cloud Hypervisor
55.0 also accept only an `Image`.

**Choice.** Kiln decompresses these kernels itself, in the new crate `kiln-compressed-kernel`.

- **A fixed order of layers:** an optional EFI program with a section `.linux`, an optional EFI
  zboot, and the compressed data. There is no recursion. Other contents of the outer program, such
  as the initramfs of a unified kernel image, are ignored. Since
  [0247](0247-unified-kernel-images.md), Kiln uses the initramfs and the command line too.
- **gzip and Zstandard only.** The distributions use no other format, and Linux 6.13 and later
  offers no other format for EFI zboot. The error for another format contains its name.
- **Decompression into guest memory.** The kernel of Fedora 44 has 80 MB. The process never
  contains it.
- **The loader thread decompresses after its confinement.** The file may come from a tenant. Only
  the first block, which contains the header, is decoded before the confinement, from at most
  256 KiB of the file.
- **The header limits the output.** It contains the size of the kernel in memory, which must fit in
  the RAM. The compressed data must not be larger than this limit and 64 KiB, because blocks without
  output would otherwise cost time without a limit.
- **A reboot decompresses the file again.** The guest has overwritten its kernel by then.
- **A custom decoder for Zstandard,** with about 1,500 lines. The files declare a window of 128 MiB,
  and an existing decoder keeps this window in its own memory. The new decoder reads its earlier
  output from the guest memory instead. It contains no `unsafe`, and constant memory is sufficient
  for it.
- **`miniz_oxide` for gzip.** It contains no `unsafe`, and its window has only 32 KiB. It is a
  dependency only on aarch64.

**The property `linux,uefi-secure-boot`.** The tests with distributions found another problem, which
concerns uncompressed kernels too. A VM with hotplug has EFI tables
([0136](0136-acpi-on-aarch64.md)). The kernels of Debian and Ubuntu contain a patch that requires
this property in the device tree. Without it, they ignored the EFI tables, found no RAM, and
panicked before the first console output. Kiln now reports that Secure Boot is disabled.

**Measured** on an Apple M4 with macOS 26 and other programs running, as medians of 11 runs with
their ranges. The decoder read from the page cache and wrote to a buffer.

| Kernel | Format | Decompressed | Time |
|---|---|---:|---:|
| Alpine Linux 3.25 | gzip | 38.2 MB | 60 ms (60 to 76) |
| Ubuntu 24.04 | gzip | 59.3 MB | 105 ms (105 to 109) |
| Fedora 44 | Zstandard | 80.3 MB | 174 ms (171 to 180) |
| Ubuntu 26.04 | Zstandard | 72.8 MB | 175 ms (172 to 180) |

`ruzstd` 0.9.1 took 163 ms for the kernel of Fedora, without the copy to the destination.

**Rejected.**

- **Decompression by the user,** with a better error message. The command depends on the
  distribution, and for Ubuntu 26.04 it needs a tool that extracts a section of an EFI program.
- **A command that converts a kernel,** as the only solution. Users would have to know that they need
  it. `kiln kernel decompress` was added later for a fast boot, in addition to the decompression at
  each boot.
- **`ruzstd` for Zstandard.** It keeps up to 128 MiB of output in the process, and returns none of
  it before the window is full. The header would therefore need a second complete decompression. It
  also contains `unsafe` code. It remains a dependency of the tests, which compare both decoders.
- **The C library of Zstandard.** It is faster, but it is C code that parses untrusted input.
- **A guest start during the decompression,** as with an `Image`. A decoder produces its output only
  in order, and Linux needs almost its complete image at once.
- **A copy of the decompressed kernel for reboots.** It would occupy up to 80 MB for each VM.
- **The start of the EFI program in the guest.** It needs the boot services of a complete UEFI
  firmware.

**Consequences.**

- The guest starts only after the decompression. The documentation recommends decompressing a kernel
  once if the boot time matters ([guide](../guest-distributions.md#decompression-of-a-kernel)).
- An uncompressed `Image` boots as before. Its plan has one additional read of 64 bytes.
- A damaged kernel is detected by its checksum during the load. The VM then ends with an error
  before the guest starts.
- x86-64 is unchanged. A `bzImage` decompresses itself.
