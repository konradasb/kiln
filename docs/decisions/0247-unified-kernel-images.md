# 0247: Unified kernel images

**Context.** A unified kernel image contains a kernel, an initramfs and a kernel command line in the
sections `.linux`, `.initrd` and `.cmdline` of an EFI program. On aarch64, Kiln booted the kernel of
such a file and ignored the other two ([0191](0191-compressed-aarch64-kernels.md)). A user had to
extract them with another tool. On x86-64, Kiln rejected the file: a `bzImage` was recognised only
at the start of a file. Firecracker 1.19.0 and Cloud Hypervisor 55.0 do not support the format.

**Choice.** Kiln uses all three sections, on both architectures. The new crate `kiln-unified-kernel`
finds them.

| Part | Spec | Result |
|---|---|---|
| Initramfs | `boot.initramfs` is set | that file |
| | not set | the section `.initrd`, if there is one |
| Command line | `boot.arguments` is set | those arguments |
| | not set | the defaults of Kiln, and then the section `.cmdline` |
| | `boot.extra_arguments` is set | in both cases, they are appended at the end |

- **The spec takes precedence, for each part separately.** A user can replace the initramfs and keep
  the command line, or the reverse.
- **The defaults of Kiln remain, and precede the command line of the file.** They select the serial
  console and a reset method that exists in the VM. A command line for physical machines has
  neither, and the guest would boot without any output. Linux uses the last value of most arguments,
  so the file can override the defaults, and `boot.extra_arguments` can override both.
- **An initramfs in the file has the same effect on the defaults as `boot.initramfs`:** they contain
  no `root=` and no `ip=`.
- **The file is parsed like `systemd-stub` does.** The first section of each name counts, the
  sections of the first profile replace the shared ones, and control characters in the command line
  become spaces.
- **Microcode and device trees are ignored.** They are for physical machines.
- **A VM from a container image uses only the kernel of the file.** Kiln provides the initramfs with
  the init process, and sets `boot.arguments` to its defaults if the
  file has a command line, unless the user does. The command line
  of the file is for another system, and an `rdinit=` in it would replace the init process.
- **Signatures are not verified.** The spec already determines which kernel boots, and the user of
  the spec can change each part.
- **On x86-64, the kernel in the file must be a `bzImage`.** An EFI program can start no ELF file.

**Untrusted files.** The parser reads the headers, the section table and at most 64 KiB of the
command line, before the confinement of the VM process. It contains no `unsafe`. The sections must
be within the file, and the loaded part of a `bzImage` within its section. The kernel and the
initramfs are loaded like separate files.

**Rejected.**

- **The command line of the file in place of the defaults.** The guest would have no console output
  unless the image was built for Kiln.
- **The command line of the file only together with its initramfs.** It usually refers to the root
  file system on the disk, which also exists with another initramfs.
- **A command that extracts the parts.** Users would have to know that they need it, and the result
  is three files again.
- **The start of the EFI program in the guest.** It needs the boot services of UEFI firmware. A VM
  with [firmware](0201-uefi-firmware.md) can do this on x86-64.

**Consequences.**

- An aarch64 guest that booted from a unified kernel image without `boot.initramfs` or
  `boot.arguments` now gets those of the file.
- `kiln kernel decompress` still writes only the kernel.
- The boot of any kernel reads a few more bytes: the first two, and the section table of an EFI
  program such as a `bzImage`.
