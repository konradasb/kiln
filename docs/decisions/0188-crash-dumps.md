# 0188: Crash dumps

**Context.** When the kernel of a guest hangs or panics, its memory shows the cause. kdump in the
guest saves it, but needs reserved memory and a second kernel, and sandboxes have neither.
Firecracker cannot dump a guest (issue 6067). Cloud Hypervisor 55 can, only on x86-64 and only with
the build option `guest_debug`, and it pauses the VM for the whole dump. A snapshot of Kiln contains the same
data, but no debugger reads its format. The user has requested dumps on request and on a panic.

**Choice.**

- **An ELF core file**, the format of QEMU and of `/proc/vmcore`. `crash` and `drgn` read it.
  - The table of the segments directly follows the header. `drgn` accepts any place, but `crash`
    8.0.6 rejects a file with the table after the memory.
  - The memory starts at 1 MiB in a file, because the registers are known only after the live copy.
    The space before it is a hole.
  - The note `VMCOREINFO` describes the kernel. Linux keeps a complete ELF note in a page of its
    own, so Kiln finds it by a search at the start of each page. QEMU needs a device and a driver
    in the guest for the same information.
- **The machinery of snapshots.** A dump is a target of the snapshot job beside files, a stream and
  a migration. It uses the live copy, the cancellation and the progress events. A dump of a guest
  with 82 MiB of used memory took 57 ms to 179 ms on an Intel Pentium J5040 with the file on a tmpfs
  (single runs).
- **A stream without holes.** A pipe cannot have holes, so a stream contains only the used parts of
  the memory, and joins parts with gaps below 64 KiB. The VM is paused, as for a snapshot stream.
- **A dump is not a snapshot for the change tracking.** The next incremental snapshot has the same
  parent as without the dump.
- **`lifecycle.panic_dump` for the panic.** Kiln opens and locks the file when it creates the VM,
  because a confined process cannot open files, and empties it only at the next panic.
- **The VM is paused from the panic to the end of the dump.** A reset, a power-off or a triple fault
  directly after the panic takes effect after the dump. A snapshot is interrupted if its memory is
  incomplete. A snapshot that copies the disks is completed first.
- **Children of a fork have no panic dump**, because two VMs cannot write to the same file.

**Rejected.**

- **The format of kdump with compression.** `makedumpfile` creates it from an ELF file. The holes
  and `zstd` for a stream achieve most of the benefit.
- **A new file for each panic.** It needs access to a directory, and a guest that panics in a loop
  would fill the disk.
- **A default path.** Each dump contains all secrets of the guest, so only the user can decide that
  it exists.

**Consequences.** A guest without a driver for pvpanic has no dump on a panic
([0142](0142-immediate-panic-reports.md)). The guide is
[crash-dumps.md](../crash-dumps.md).
