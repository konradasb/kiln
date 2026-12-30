# 0267: Snapshots on macOS

**Context.** VMs on a Mac had no snapshots, because the state of the interrupt controller is opaque,
and because macOS has neither `userfaultfd` nor a record of the pages that a guest writes
([0261](0261-hypervisor-independent-core.md)). The commands, the API and the files should be the
same as on Linux, and the paths on Linux should not change.

**State of the vCPUs.** The registers have the IDs of KVM, so the format of a snapshot does not
change. A test on the framework reads every register that `hv_vcpu_get_sys_reg` knows, and fails if
one is neither saved nor on a list of registers that a guest cannot change. This comparison added
the breakpoints and watchpoints, `MDSCR_EL1`, `MDCCINT_EL1`, the physical timer and the registers of
SME and of the software context.

**State of the interrupt controller.** `hv_gic_state_create` returns a property list of 126 kB
without a documented format. It omits the registers of the CPU interface, which are therefore part
of the state of each vCPU. The snapshot contains the list in the new optional field `opaque`.

- **Between systems.** A state with this field is refused on Linux, and a state without it on
  macOS, with [KILN-E0501](../errors.md#kiln-e0501). A translation would need the private format.
- **Between versions of macOS.** Apple guarantees nothing. The framework checks the version in the
  list, and Kiln reports its error.
- **From an attacker.** The framework refused all truncated and random states. Of 20,000 states
  with changed values, it refused 14,536 and accepted 5,461, which affect only the guest. Three
  ended the process with `SIGTRAP`, because they had set bit 7 of `GICD_CTLR`. A guest that writes
  this bit has the same effect on its own VM.

**Memory during the save.** The pause of the guest should not depend on the speed of the disk.

| Candidate | Result |
|---|---|
| Write the memory while the guest is paused | the pause of a guest with 1.6 GiB in use is 1 s or longer |
| Record written pages with `hv_vm_protect`, as QEMU does | an exit for each first write to a page, and a pause for the last pages |
| `clonefile` of a file with the guest memory | the memory must be a shared file, whose pages macOS writes to the disk |
| Copy-on-write copy with `mach_vm_remap` | 36 ms for 1.5 GiB in use, with the method below |

Kiln uses `mach_vm_remap` with `copy = TRUE`. The new mapping keeps the content of this instant, and
the kernel copies each page that the guest writes afterwards. The guest resumes before the first
byte is written to a file.

The kernel must protect each page that the guest can write, in units of 4 KiB. For 1.5 GiB that a
guest had just written, the copy therefore took 139 ms. Kiln first unmaps the memory from the guest
with `hv_vm_unmap` and maps it again, which discards the page tables of the guest. Both steps
together took 36 ms. The guest then faults in its pages again. Its next write to all of them took
381 ms, instead of 569 ms with protected pages (medians of 12 rounds in a C program, Apple M4).

The other order of the files is a consequence: the disks are first,
because the guest waits before it overwrites a sector that has not been copied, and the memory is
second. On Linux, the live copy ([0107](0107-live-memory-copy-for-snapshots.md)) and the order remain.

A stream still pauses the guest until its end, as on Linux.

**Memory after a restore.** `--load lazy` maps the file with `MAP_PRIVATE`, and `hv_vm_map` maps this
memory into the guest. The guest reads pages of the page cache, and its writes go to private copies.
A test compares the files of a snapshot before and after its guests have run. After a truncation of
the file, a private mapping kept its old content on macOS 26.5, whereas the guest ends on Linux.
Apple does not document this, so the files must still not change.

**Confinement.** The sandbox profile does not change. The client opens the files, as on Linux, and
the VM process receives descriptors. The profile permits reads, writes, truncations and
synchronizations of open files, but it denies `fstat` for a file that is open only for writing. Kiln
then derives the type and the size from seeks.

**Not supported.** Incremental snapshots and live migration need the record of written pages. Memory
servers need `userfaultfd`. The working set of a VM cannot be recorded, because macOS does not
report the pages that a guest has read. All of these fail with an error that names Linux.

**Measurements.** Apple M4 with 16 GiB, macOS 26.5.1, internal SSD, guest with 1 vCPU, 25 runs each,
while other programs used the Mac (load average 4 to 5). The time is that of the whole command. The
pause is the longest gap in the output of a guest that prints a line each 0.7 ms (first snapshot of
20 VMs each, load average 5 to 9).

| Median | 512 MiB, 50 MiB in use | 2 GiB, 1.6 GiB in use |
|---|---:|---:|
| `kiln snapshot create` | 88 ms | 4.6 s (1.1 to 5.7 s) |
| Pause of the guest | 10 ms | 85 ms |
| `kiln snapshot restore --load lazy` | 14 ms | 41 ms |
| `kiln snapshot restore --load eager` | 19 ms | 222 ms |

The time of a creation depends on the speed of the SSD at that moment. The time of a lazy restore
grows with the file, because `mmap` with `MAP_PRIVATE` took 8 to 22 ms for the file of 2 GiB.

**Known limits.**

- **The physical counter of the guest** (`CNTPCT_EL0`) has no offset in the framework, and jumps to
  that of the host. Linux uses the virtual counter.
- **While the snapshot is written, the host needs memory** for the pages that the guest changes
  meanwhile, at most as much as the guest has.
- **`F_FULLFSYNC` delays other writes to the same volume.** The console log of a guest waited for
  about 90 ms at the end of a snapshot of 1.6 GiB. The guest itself was not paused.

**Other projects.** Firecracker and Cloud Hypervisor do not run on macOS. [QEMU][qemu]
also stores the property list unchanged in its migration format. libkrun has no interface for
snapshots. [smolvm][smolvm] copies the memory with `mach_vm_remap` too. Its documentation reports
that a checkpoint of a Mac also continues on aarch64 Linux.

[qemu]: https://github.com/qemu/qemu/blob/master/hw/intc/arm_gicv3_hvf.c
[smolvm]: https://github.com/smol-machines/smolvm/blob/main/docs/branching.md
