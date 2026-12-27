# kiln-core-file

ELF core files of a guest, for debuggers of its kernel.

**Used by** `kiln-vmm`, `kiln-sdk` · **No `unsafe`**

## The problem

The memory of a guest shows why its kernel has crashed. The debuggers `crash` and `drgn` can read
this memory, but not from a snapshot of Kiln, which has a format of its own. They read core files.

This crate creates the parts of a core file that are not memory. `kiln-vmm` writes them together
with the memory. The dump of a Debian 13 guest with 1 GiB of memory after a panic occupies 192 MiB,
and `crash` shows the stack of the process that caused the panic.

## Background: core files

A program that crashes leaves a core file on Linux. It is an ELF file, like an executable, but its
segments are ranges of memory. A dump of a whole machine has the same format, with physical
addresses. It has three parts besides the memory:

| Part | Content |
|---|---|
| Header | the processor architecture, and the size of the table |
| Table | one entry for each memory range, with its address and its position in the file, and one entry for the notes |
| Notes | the registers of each CPU, and a description of the kernel |

**The description of the kernel** is a text with the name `VMCOREINFO`. A debugger needs it because
Linux loads itself at a random address. It contains this address, the version, and the layout of
the central data structures:

```text
OSRELEASE=6.12.122+deb13-cloud-amd64
PAGESIZE=4096
SYMBOL(init_uts_ns)=…
KERNELOFFSET=…
```

Linux prepares this text at boot for kdump. It is an ELF note in a page of its own.

## How it works

```text
position 0     64       …        1 MiB
         ┌──────┬───────┬───────┬───────────────────────────┐
         │header│ table │ notes │ memory                    │
         └──────┴───────┴───────┴───────────────────────────┘
                └──── Index ────┘
```

- **`Index` contains the table and the notes.** `crash` requires the table at the start of the file.
- **A dump of a running guest writes the memory first.** The registers are not known before the
  pause at the end. The memory therefore starts at a fixed position, and the index is written into
  the space before it. The header is last: a file without it is not a core file.
- **A stream has the index first**, with the final positions. `ReceivedSize` checks whether a stream
  has arrived completely, because an interrupted connection looks like its end.
- **`kernel_note` finds the description of the kernel.** The caller passes the start of each page.
  The first 24 bytes are sufficient to skip almost all pages.

## How it fails

- **There is no description of a kernel**, for example before the guest has booted, or with another
  operating system. The dump has no such note. `kiln dump` then prints a warning.
- **The guest changes the description.** The guest is untrusted, so the size is limited to a page.
  The version is reported only if it consists of printable ASCII characters.
- **The memory has more than 65,533 ranges.** The format cannot represent them. `kiln-vmm` joins
  ranges until they fit.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 has no core files. Cloud Hypervisor 55.0 writes them for x86-64, with an
additional note for `crash` that QEMU has defined, and without the description of the kernel.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Index` and the header |
| `note.rs` | the format of the notes |
| `kernel_note.rs` | the search for the description of the kernel |
| `processor.rs` | the registers of each architecture |
| `received_size.rs` | the check of a received stream |

## Tests

```bash
cargo test -p kiln-core-file
```

- The unit tests read the files as a debugger does, and property tests pass arbitrary pages.
- `crates/kiln-vmm/tests/linux_guests/dumps.rs` dumps a running Linux guest, and
  `panics.rs` a guest after a panic.

## Design decisions

- [0188](../../docs/decisions/0188-crash-dumps.md): the format, the search for the description and
  the dump on a panic
