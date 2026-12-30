# kiln-unified-kernel

Parser for unified kernel images.

**Used by** `kiln-boot`, `kiln-compressed-kernel` and `kiln-command-line` · **No `unsafe`**

## The problem

A *unified kernel image* (UKI) is one file with a kernel, an initramfs and a kernel command line.
Distributions and image builders such as `mkosi` create it, because one signature then covers the
complete boot. The file is a program for UEFI firmware, and a direct boot has no firmware. The boot
loader of the VMM must therefore extract the parts itself.

## Background: the format

The file is an EFI program in the format PE, which Windows also uses. It consists of named
*sections*, and a table with the position and the size of each. The [specification of unified kernel
images](https://uapi-group.org/specifications/specs/unified_kernel_image/) defines the names:

| Section | Content | Use in Kiln |
|---|---|---|
| `.linux` | the kernel: a `bzImage` on x86-64, an `Image` or a [compressed kernel](../kiln-compressed-kernel/README.md) on aarch64 | yes |
| `.initrd` | the initramfs | yes |
| `.cmdline` | the kernel command line | yes |
| `.profile` | the start of a *profile*, a variant of the image with sections of its own | the first profile |
| `.ucode` | microcode for the processor of a physical machine | no |
| `.dtb`, `.dtbauto` | device trees of physical machines | no, because Kiln describes its own hardware |
| others | the program that UEFI firmware starts, a splash image, signatures and the name of the system | no |

The section `.linux` identifies the format. The EFI program that Ubuntu 26.04 adds to its aarch64
kernels has it too, without the other two.

## How it works

`UnifiedKernel::find` reads the section table and returns the parts:

- **The kernel and the initramfs are parts of the file** (`FilePart`), which the caller loads
  directly into the guest memory.
- **The command line is text.** It ends at the first zero byte. Line breaks and other control
  characters become spaces, as in `systemd-stub`, the usual EFI program of such an image.
- **Only the first profile is used,** which is also the default of `systemd-stub`. Its sections
  replace those before the first section `.profile`.
- **The first of several sections with the same name counts.**

## How it fails

The file is untrusted, and all positions and sizes are checked:

- **A relevant section is outside the file:** an error names the section.
- **The command line is larger than 64 KiB, or is not valid UTF-8:** an error. Linux reads at most
  2 KiB of it.
- **The file is not an EFI program, or has no section `.linux`:** `find` returns `None`, because it
  may be a kernel in another format.

The parser does not verify signatures. Whoever selects the file for a VM also controls the VM.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 do not support unified kernel images in a direct boot.
UEFI firmware in Cloud Hypervisor can start one from a disk, and so can [firmware in
Kiln](../../docs/firmware.md).

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the selection of the sections, and the command line |
| `section_table.rs` | the section table of an EFI program |
| `file_part.rs` | reads within the bounds of a part of a file |
| `files.rs` | creates EFI programs, for tests |

## Tests

```bash
cargo test -p kiln-unified-kernel
```

The fuzz target `compressed_kernel` parses valid and damaged images, and `kernel` boots them.
`crates/kiln-vmm/tests/linux_guests/boot_formats.rs` boots Linux from one.

## Design decisions

- [0247](../../docs/decisions/0247-unified-kernel-images.md): the parts that Kiln uses, and their
  precedence
