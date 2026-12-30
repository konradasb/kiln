# 0267: Snapshots, migration and forks on macOS

**Context.** VMs on a Mac had no snapshots, because the state of the interrupt controller is opaque,
and because macOS has neither `userfaultfd` nor a record of the pages that a guest writes
([0261](0261-hypervisor-independent-core.md)). They had no forks, because the Linux implementation
forks the VM process ([0058](0058-a-forked-vm-is-a-forked-process.md)). The commands, the API and
the files should be the same as on Linux, and the paths on Linux should not change.

**State of the vCPUs.** The registers have the IDs of KVM, so the format of a snapshot does not
change. A test on the framework reads every register that `hv_vcpu_get_sys_reg` knows, and fails if
one is neither saved nor on a list of registers that a guest cannot change. This comparison added
the breakpoints and watchpoints, `MDSCR_EL1`, `MDCCINT_EL1`, the physical timer and the registers of
SME and of the software context.

**State of the interrupt controller.** `hv_gic_state_create` returns a property list of 126 kB
without a documented format. It omits the registers of the CPU interface, which are therefore part
of the state of each vCPU. The snapshot contains the list in the new optional field `opaque`.

- **Order of the vCPUs.** The list identifies the vCPUs by the order of their creation. Each vCPU has
  a thread that creates it, so the order was random, and 14 of 110 clones of a VM with two possible
  vCPUs lost their timer. Kiln now creates the vCPUs in the order of their indices.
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

The other order of the files is a consequence: the disks are first, because the guest waits before
it overwrites a sector that has not been copied, and the memory is second. On Linux, the live copy
([0107](0107-live-memory-copy-for-snapshots.md)) and the order remain.

A stream still pauses the guest until its end, as on Linux.

**Memory after a restore.** `--load lazy` maps the file with `MAP_PRIVATE`, and `hv_vm_map` maps
this memory into the guest. The guest reads pages of the page cache, and its writes go to private
copies. A test compares the files of a snapshot before and after its guests have run. After a
truncation of the file, a private mapping kept its old content on macOS 26.5, whereas the guest ends
on Linux. Apple does not document this, so the files must still not change.

**Confinement.** The sandbox profile does not change. The client opens the files, as on Linux, and
the VM process receives descriptors. The profile permits reads, writes, truncations and
synchronizations of open files, but it denies `fstat` for a file that is open only for writing. Kiln
then derives the type and the size from seeks.

**Not supported.** Memory servers need `userfaultfd`. The working set of a VM cannot be recorded,
because macOS does not report the pages that a guest has read. Both fail with an error that names
Linux.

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

## Incremental snapshots

An incremental snapshot needs the pages that the guest has written since the previous one. The
framework does not record them, but `hv_vm_protect` can take the write access from the guest.

**Choice.** While `memory.track_changes` is set, the memory of the guest is read-only at first. The
first write to a page causes an exit. Kiln then records the page and makes it writable, and the
guest repeats the write. When a snapshot has read the record, the guest loses the access again. The
unit is 4 KiB, which is the size of the guest pages that Kiln requests from macOS 26. The writes of
the devices are in the log of Kiln, as on Linux.

| Alternative | Result |
|---|---|
| Record blocks of 16 KiB or more | fewer exits, but larger snapshots after scattered writes |
| Let the processor mark the written pages | the framework does not give access to these marks |
| Compare the memory with the previous snapshot | reads all of the memory for each snapshot |

`kiln reclaim` uses the same record.

**Return of free memory.** The usual advice `MADV_FREE` has three problems on macOS, all without an
error:

- It keeps the content until the host needs memory, so the next snapshot contains it.
- It ignores pages that only the guest has used, because they are not in the page table of Kiln.
- It ignores pages that a copy-on-write copy has shared, until they are written again.

For the balloon and `kiln reclaim`, Kiln therefore zeroes the pages, maps them into its process
(`MADV_WILLNEED`) and then frees them with `MADV_FREE_REUSABLE`. If macOS refuses to zero shared
pages, Kiln writes the zeros. `mincore` shows which pages were freed, so `kiln reclaim` counts no
page twice. For 600 MiB in a 1 GiB guest, the command took 123 ms, and the guest was paused for
126 ms (Apple M4, load average 3, medians of 10 VMs). In one of these VMs, the physical footprint of
the process went from 729 to 234 MB.

The copy-on-write copy remains the way in which the guest continues while the files are written. A
live copy as on Linux has no advantage for a file.

**Restore of a chain.** `--load lazy` maps each part of the memory from the snapshot that contains
it. Three properties of macOS matter here:

- **Host pages have 16 KiB,** and a mapping consists of whole pages. A host page whose content is in
  several snapshots is therefore read during the restore.
- **A private mapping of a file takes 0.1 to 0.6 ms,** and longer for a larger file. A copy-on-write
  copy of a part of such a mapping takes about 1 µs. Kiln maps each file once, and copies the parts.
  With 1,024 parts of files of 1 GiB, this took 7 ms instead of 713 ms.
- **A read of a file into its own private mapping can block forever.** Kiln reads all data before the
  first mapping, and guest memory refuses such a read afterwards.

Linux maps up to 1,024 parts, and otherwise loads the memory with `userfaultfd`. macOS has no such
alternative, so the limit is 16,384 parts there. Beyond it, the restore reads all of the memory.

**Measurements.** Apple M4 with 16 GiB, macOS 26.5.1, internal SSD, guest with 1 vCPU and
`memory.track_changes`, load average 3 to 4. The guest prints a line each 0.3 ms or more, and the
pause is the longest gap in this output. All values are medians of 10 VMs.

| | 512 MiB, 32 MiB filled | 2 GiB, 1.5 GiB filled |
|---|---:|---:|
| Full snapshot: command | 111 ms | 844 ms |
| Full snapshot: pause | 20 ms | 60 ms |
| Incremental, 10 MiB written: command | 64 ms | 76 ms |
| Incremental, 10 MiB written: pause | 11 ms | 19 ms |
| Lazy restore of the full snapshot | 21 ms | 25 ms |
| Lazy restore of a chain of three | 21 ms | 23 ms |

A guest wrote 128 MiB to a file in its memory in 144 ms directly after a snapshot, and in 86 ms
without the record. The difference is 1.8 µs for each page. Later writes to the same pages took 14
to 15 ms in both cases.

## Live migration

With the record of written pages, a migration works as on Linux
([0175](0175-live-migration-by-precopy.md)): the memory is copied in passes while the guest runs,
and only the last pages during the pause.

- **Between systems.** The state of the interrupt controller has another format on each system, but
  arrives after the memory. The outline of a VM on macOS therefore has the new field
  `has_opaque_interrupt_state`, and the destination refuses the wrong format before the copy. Linux
  omits the field, so its outline does not change. Kiln 1.0 does not know the field, and refuses the
  outline too.
- **Unix sockets.** macOS gives them buffers of 8 KiB. With 256 KiB, a migration within one Mac took
  102 ms instead of 450 ms (medians of 3 and 2 runs). TCP adjusts its buffers itself, so Kiln does
  not change them.

A guest with 512 MiB wrote a time stamp to its kernel log each 0.3 ms or more, and moved between two
processes of the same Mac (Apple M4, load average 3, medians of 10 migrations). The pause is the
longest gap between two time stamps. The second longest gap was 5 to 7 ms.

| Guest | `kiln migrate` | Pause |
|---|---:|---:|
| 200 MiB of random data | 95 ms | 12 ms |
| The same, while a process writes 64 MiB repeatedly | 108 ms | 13 ms |

## Forks

**Problem.** On Linux, the VM process forks itself, and the child creates a new VM with the
inherited memory. On macOS, `hv_vm_create` fails in such a child, because the library of
Hypervisor.framework remembers the VM of the parent. `fork` also took 47 to 65 ms for a guest with
512 MiB in use, because the kernel protects each page that the guest can write.

**Candidates**, measured with C programs (Apple M4, macOS 26.5.1, guest pages of 4 KiB). The time is
that of the memory alone:

| Candidate | 512 MiB in use | 1.5 GiB in use | Result |
|---|---:|---:|---|
| `fork` of the VM process | 47 to 65 ms | 107 to 120 ms | the child cannot create a VM |
| Guest memory in a shared file, `msync` and `clonefile` | 156 ms | 1123 ms | writes the memory to the disk |
| Copy-on-write Mach memory entry for another process | 65 ms | 187 ms | works |
| The same, after `hv_vm_unmap` and `hv_vm_map` | 15 ms | 36 ms | **chosen** |

The values are medians of 12 to 25 rounds. The last row was measured with `mach_vm_remap`, which
makes the same kind of copy.

**Choice.** The process of a forkable VM forks a *helper* before it uses the framework for the first
time. For `kiln fork`, the VM process does the following while the guest is paused:

1. It discards the page tables of the guest, as for a snapshot.
2. It creates a memory entry with `MAP_MEM_VM_COPY` for each region of the guest memory, and sends
   the rights to the helper.
3. It sends the machine state and the open files of each child over a Unix socket.

The helper maps the copies, and forks once for each child. The child has never used the framework,
so it creates a VM in the same way as a restore. It also starts a helper of its own, and can be
forked too.

- **Transfer of the rights.** A Unix socket cannot transfer Mach rights, and the sandbox denies the
  registration of a service. The VM process and its helper therefore connect once through an
  exception port, which a forked process inherits.
- **Transfer of the files.** On macOS, `sendmsg` with files fails with `EMSGSIZE` if the buffer of
  the receiver has too little space, and does not wait. The receiver therefore requests each part.
- **Children without a parent.** A child runs only after the helper has sent the process IDs to the
  VM process. If this process has ended, or has waited for more than 30 s, the children exit, and no
  unknown VM remains.
- **Main function of a child.** On Linux, this is a closure of the VM process. The helper was forked
  before the closure existed, so a program registers one function with `set_main_of_children`, and
  each child receives a message for it.
- **Confinement.** The helper installs the sandbox profile of the VM process at the same time as
  this process. Only the profiles of a forkable VM and of a file server permit `fork`. The children
  inherit them, and neither profile permits the start of a program.
- **Shared directories.** Each file server forks itself for each child, as on Linux
  ([0099](0099-shared-host-directories.md)). The child also receives a connection to the process
  that starts the servers of added directories.
- **Lifetime.** The helper exits with its VM process, and at once if the VM is not forkable.
  Children continue without both. If the helper is killed, the VM continues, and `kiln fork` fails.

**Effect on other VMs.** The start of the helper has no measurable effect on the boot: a VM that is
not forkable had booted after 74.9 ms with a helper, and after 74.8 ms without one (medians of 40
runs each, 256 MiB, load average 2.7).

**Measurements.** The same Mac, with a load average of 2 to 3. The guest filled a file in its
memory, and then printed a line each 0.5 ms. The pause is the longest gap in this output, and the
command is `kiln fork`. All values are medians.

| Guest | First fork of a VM: pause | Command | Later forks: pause | Command |
|---|---:|---:|---:|---:|
| 512 MiB, nothing filled | 21 ms | 44 ms | 10 ms | 20 ms |
| 512 MiB, 350 MiB filled | 40 ms | 61 ms | 8 ms | 15 ms |
| 2 GiB, 1.5 GiB filled | 85 ms | 104 ms | 14 ms | 21 ms |
| 512 MiB, nothing filled, ten children | not measured | not measured | 20 ms | 29 ms |

The first fork was measured with 20 VMs for each guest, and the later ones with 25 forks of one VM,
including its first. The discard of the page tables and the copy took 9.4 ms in the first fork of a
guest with 256 MiB, and 0.4 ms in the following ones (single runs). The guest had accessed few pages
since the previous fork, so its page tables were small.

**Known limits.**

- **The physical counter of the guest** (`CNTPCT_EL0`) has no offset in the framework, and jumps to
  that of the host. Linux uses the virtual counter.
- **While the snapshot is written, the host needs memory** for the pages that the guest changes
  meanwhile, at most as much as the guest has.
- **`F_FULLFSYNC` delays other writes to the same volume.** The console log of a guest waited for
  about 90 ms at the end of a snapshot of 1.6 GiB. The guest itself was not paused.

**Other projects.** Firecracker and Cloud Hypervisor do not run on macOS, and cannot fork a running
VM on Linux. [QEMU][qemu] also stores the property list unchanged in its migration format. libkrun
has no interface for snapshots. [smolvm][smolvm] copies the memory with `mach_vm_remap` too. Its
documentation reports that a checkpoint of a Mac also continues on aarch64 Linux.

[qemu]: https://github.com/qemu/qemu/blob/master/hw/intc/arm_gicv3_hvf.c
[smolvm]: https://github.com/smol-machines/smolvm/blob/main/docs/branching.md
