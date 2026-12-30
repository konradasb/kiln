# kiln-boot

Kernel, initramfs and firmware loader.

**Runs in** the VM process · **Linux and macOS** · **No `unsafe`**

## The problem

A PC needs firmware and a boot loader before the kernel starts. Both take time, and a VM needs
neither of them. Kiln therefore starts the kernel directly (*direct boot*).

The remaining work is mainly a copy: a Linux kernel for a VM has a size of about 40 MB. On a small
server, this copy took more time than all other steps of the VM start together. Kiln therefore
starts the guest before the kernel is loaded completely:

| | Command to guest start |
|---|---:|
| Complete copy first | 19.4 ms (18.7 to 19.6) |
| Padding in the kernel file skipped | 18.1 ms (17.6 to 19.2) |
| Also: guest start during the copy | **10.2 ms** (8.9 to 11.4) |

(Medians of 12 runs with 95% intervals, on the lab host, an Intel Pentium J5040. From
[decision 0031](../../docs/decisions/0031-start-before-all-is-loaded.md).)

The time until the end of the boot remains the same, about 114 ms. The kernel needs almost all of
its image within the first 12 ms, and now waits for the copy during that time.

## Background: what a kernel expects

A boot loader has three tasks:

1. **Load the kernel** at the correct address in memory. The *initramfs* is an optional small file
   system, which is loaded too.
2. **Write the boot parameters** to memory: the kernel command line, a map of the RAM, and the
   address of the initramfs.
3. **Set the registers** of the first processor, and jump to the *entry point* of the kernel.

There are two file formats for Linux kernels on x86-64:

- **`vmlinux`** is an uncompressed ELF file, the usual format for programs on Linux. An ELF file
  consists of *segments*, each with a target address.
- **`bzImage`** is compressed, and contains a small program that decompresses it. This format is
  common in distributions. The decompression takes additional time in each boot.

On aarch64, Linux has a single format for direct boot, **`Image`**. It is uncompressed, and begins
with a header of 64 bytes. Most distributions compress this file, and wrap it in programs for UEFI
firmware ([`kiln-compressed-kernel`](../kiln-compressed-kernel/README.md)).

A *unified kernel image* is an EFI program that contains a kernel in one of these formats, an
initramfs and a command line ([`kiln-unified-kernel`](../kiln-unified-kernel/README.md)).

On x86-64, there are also two *boot protocols*, which define the parameters and registers: the
64-bit protocol of Linux, and *PVH*, which originates from Xen and is supported by other systems
too, such as FreeBSD. On aarch64, the kernel receives the address of a *device tree*, which contains
all parameters and describes the hardware ([`kiln-device-tree`](../kiln-device-tree/README.md)).

## How it works

```mermaid
flowchart LR
    files["kernel<br>initramfs<br>arguments"] --> plan["plan<br>(validate and place)"]
    plan --> write["write the<br>boot parameters"]
    write --> start["guest starts"]
    write --> load["loader thread copies<br>pieces of 2 MiB"]
    start -.->|"access to a missing piece:<br>load this piece next"| load
```

**Selection of the protocol (x86-64).** An ELF file with a PVH entry point uses PVH. All other
kernels use the 64-bit protocol.

**Unified kernel images.** The initramfs is part of the same file, and is loaded like a separate one.
If the caller specifies another initramfs, that one is used. The caller also decides what happens to
the command line in the file (`EmbeddedParts`), because the complete one depends on the devices of the
VM ([decision 0247](../../docs/decisions/0247-unified-kernel-images.md)).

**Guest start during the copy.** Kiln *withholds* the memory of the images with `userfaultfd`, a
mechanism of the Linux kernel. An access to missing memory suspends the vCPU, and notifies the
loader thread. This thread loads the requested piece next. The guest does not notice anything except
the delay.

**Skipping zeros.** New guest memory is already zeroed. Zeros in the kernel file therefore do not
have to be copied, and the host does not have to allocate memory for them:

- The section table of an ELF file identifies regions that only contain padding. In the kernel for
  the tests, these are 5 MB.
- The file system knows the *holes* of a sparse file: regions without storage, which contain zeros.
  The memory of a hole is neither withheld nor loaded.
- Pieces that probably contain only zeros are loaded last. If the guest has not accessed such a
  piece by then, Kiln verifies the zeros and skips it. This verification must read the piece.

The kernel for the tests has another 12 MiB of zeros in its data. With the kernel as a sparse file,
a guest with 512 MiB booted in 114.2 instead of 116.9 ms (medians of 40 runs on the same host,
[decision 0151](../../docs/decisions/0151-holes-of-kernel-images.md)).

**Compressed kernels (aarch64).** Kiln decompresses the kernel into the guest memory. The guest
starts only afterwards, because a decoder cannot produce a requested piece without all earlier ones.
The kernel of Fedora 44 takes 174 ms on an Apple M4. A reboot decompresses the file again.

- The plan needs only the header of the kernel, which is in the first compressed block.
- The loader thread decompresses the rest after its confinement, because the file may come from a
  tenant.
- The size in the header limits the output, and must fit in the RAM.

**Early memory.** The host clears each page of 2 MiB at its first use, which takes up to 0.4 ms
while the vCPU waits. Linux always uses the same regions first: the memory after its image, and the
end of the RAM. This crate returns these ranges, and the loader thread touches them in advance.

**Firmware (x86-64).** Unmodified cloud images of distributions contain their own boot loader, which
needs UEFI firmware. `plan_firmware` loads an ELF file with a PVH entry point in place of the
kernel, and passes a memory map without an initramfs and without arguments. The firmware then loads
the boot loader from a disk ([decision 0201](../../docs/decisions/0201-uefi-firmware.md)).

**Memory layout.** On x86-64, the kernel file determines the address of the kernel, and the
parameters are below 640 KiB. On aarch64, the start of RAM contains the device tree and the kernel:

```text
4 GiB            + 2 MiB                                        end of RAM
├─ device tree ──┼─ kernel ──┬─ free ──────────────┬─ initramfs ─┤
```

For a VM with hotplug, the upper half of the first 2 MiB contains the EFI and ACPI tables
([`kiln-efi`](../kiln-efi/README.md)).

**MP table (x86-64).** This table describes the processors for systems without ACPI. Linux does not
need it here, but searches 64 KiB of memory for it. The search costs 4 ms per boot, so Kiln provides
the table at the first searched address.

**Reset vector (x86-64).** The ACPI tables of Kiln describe a machine with *reduced hardware*. On
such a machine without EFI, Linux restarts by a jump to the reset vector, where a PC has its
firmware. Kiln writes a few instructions there, which reset the machine through the keyboard
controller. Without them, a guest whose command line has no `reboot=` hangs at a reboot.

## How it fails

- **The kernel is not supported or invalid:** Kiln rejects the VM before the guest starts, and the
  error names the problem. All sizes and addresses in the file are validated.
- **An aarch64 kernel is compressed in a format other than gzip or Zstandard:** the VM is rejected
  too, and the error names the format.
- **A compressed kernel is damaged:** Kiln ends the VM with an error before the guest starts.
- **The guest has too little memory** for the kernel or the initramfs: the VM is rejected too.
- **The kernel file is truncated or unreadable during the copy:** the guest is already running, so
  Kiln ends the VM with an error (KILN-E0408).
- **The host does not permit `userfaultfd`,** for example because Kiln runs without root privileges,
  or the kernel is older than Linux 6.8: the guest starts after the complete copy.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Formats on x86-64 | `vmlinux`, `bzImage` | `vmlinux`, `bzImage` | `vmlinux` with PVH, `bzImage` |
| Formats on aarch64 | `Image`, also with gzip or Zstandard, as EFI zboot, or in a section `.linux` | `Image` | `Image` |
| Unified kernel images | yes | no | no |
| Firmware | UEFI on x86-64 | no | UEFI |
| Copy of the kernel | in a separate thread | in sequence with the other steps | in a separate thread |
| Guest start | during the copy | after the copy | after the copy |

## Code map

| File | Contents |
|---|---|
| `kernel.rs` | the position of a kernel |
| `arguments.rs` | validation of the command line |
| `initramfs.rs` | the position of the initramfs |
| `embedded_parts.rs` | the initramfs and the command line of a unified kernel image |
| `x86_64.rs` | the sequence of a boot, and the memory layout of the parameters |
| `x86_64/kernel.rs`, `x86_64/kernel/` | the formats `vmlinux` and `bzImage` |
| `x86_64/start_info.rs` | the parameters of the PVH protocol |
| `x86_64/zero_page.rs` | the parameters of the Linux protocol |
| `x86_64/entry_state.rs` | the initial registers |
| `x86_64/mp_table.rs` | the MP table |
| `x86_64/reset_vector.rs` | the code at the reset vector |
| `x86_64/memory_map.rs` | the map of the RAM |
| `aarch64.rs` | the sequence of a boot on aarch64, and the positions of the device tree and of the EFI and ACPI tables |
| `aarch64/image.rs` | the format `Image` |
| `aarch64/compressed_image.rs` | the decompression into the guest memory |
| `aarch64/entry_state.rs` | the initial registers |
| `guest_images.rs` | loading while the guest runs |
| `image_loading.rs` | the copy, and the search for holes and zeros |
| `early_memory.rs` | the memory that Linux uses first |

## Tests

```bash
cargo test -p kiln-boot                # on Linux or macOS
```

- Property tests load damaged kernels, which must never cause a crash.
- The fuzz target `kernel` loads each file with both methods, and compares the resulting memory.
- `tests/linux` boots Linux with KVM in all formats, and checks the messages of the kernel. It
  requires the lab host, or `cargo xtask test --on mac` for aarch64.

## Design decisions

- [0028](../../docs/decisions/0028-private-guest-memory.md): huge pages, and early memory
- [0029](../../docs/decisions/0029-configuration-spaces-as-memory.md): the MP table
- [0031](../../docs/decisions/0031-start-before-all-is-loaded.md): the guest start during the copy
- [0114](../../docs/decisions/0114-aarch64-direct-boot.md): direct boot on aarch64
- [0136](../../docs/decisions/0136-acpi-on-aarch64.md): ACPI on aarch64
- [0151](../../docs/decisions/0151-holes-of-kernel-images.md): holes of sparse kernel images
- [0191](../../docs/decisions/0191-compressed-aarch64-kernels.md): compressed kernels on aarch64
- [0201](../../docs/decisions/0201-uefi-firmware.md): UEFI firmware
- [0247](../../docs/decisions/0247-unified-kernel-images.md): unified kernel images
