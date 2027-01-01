# kiln-memory

Guest RAM: allocation, layout and bounds-checked access.

**Used by** all devices, the loader, and the snapshot and paging code · **Works on** Linux, x86-64
and aarch64; on macOS, without `userfaultfd` and huge pages · **Confines all `unsafe` code
for guest memory**

## The problem

The RAM of a guest is ordinary memory of the VMM process. The VMM has to solve two problems with it.

**Speed.** Fresh memory has no pages. At the first access to a page, the vCPU stops while the host
allocates and zeroes the page. The kind of memory determines how often this happens. The following
numbers are medians of 24 boots of the same guest on an Intel Pentium J5040:

| Guest memory | Cold boot |
|---|---:|
| Private memory with 2 MiB pages | 112.4 ms |
| Private memory with 4 KiB pages | 163.6 ms |
| Shared memory in a file (memfd) | 168.0 ms |

**Safety.** The guest can write any address and any length into the queues of its devices, and it
can change the memory at any time. A VMM that trusts such an address reads its own secrets into a
guest's disk, or overwrites its own data.

This crate is the only code in Kiln that accesses guest memory. All other crates use its checked
interface and need no `unsafe` code.

## Background: how a guest gets its memory

The VMM reserves a range of its own address space with `mmap`, and tells KVM at which guest address
this range appears. There is one block of memory with two views:

```text
guest addresses                         addresses in the Kiln process
┌──────────────────┐ 0                  ┌──────────────────┐
│ RAM, up to 3 GiB │ ─────────────────▶ │ first mapping    │
├──────────────────┤                    └──────────────────┘
│ devices          │ no RAM here
├──────────────────┤ 4 GiB              ┌──────────────────┐
│ the rest of RAM  │ ─────────────────▶ │ second mapping   │
├──────────────────┤                    └──────────────────┘
│ hotplug range    │ ─────────────────▶ third mapping, plugged in blocks
└──────────────────┘
```

The gap below 4 GiB exists because older devices only support 32-bit addresses. On aarch64, all RAM
is above the devices.

Three features of Linux are important here:

- **Huge pages.** A page normally has 4 KiB. Linux can use pages of 2 MiB instead, with one
  allocation in place of 512. The processor also has to search shorter page tables. This only works
  if the memory is aligned to 2 MiB both in the guest and in the process.
- **Private file mappings.** A file can appear as memory. A page is read from the file at the first
  access, and copied at the first write. The file does not change.
- **`userfaultfd`.** A program can register a memory range, and is notified when another thread
  accesses a missing page. The thread waits until the program provides the page.

## How it works

**Allocation.** `GuestMemory::new` creates one mapping for each range of RAM. By default, the memory
is private and aligned to 2 MiB, with huge pages. The mappings are excluded from core dumps. The
owner of a VM can also select pages of 4 KiB, or huge pages that the administrator has reserved.

`GuestMemory::allocate_all` allocates all pages before the guest starts, with several threads. With
three threads, the allocation of 1 GiB took 50 ms, compared with 121 ms with one thread (VM on an
Apple M4). On an Intel Pentium J5040, it took 189 ms, compared with 207 ms, probably because its
memory bandwidth is the limit.

**Checked access.** Every access takes a guest address and a size. If any byte is outside RAM, the
access returns an error and has no effect.

```rust
let header: RequestHeader = memory.read(address)?;   // a copy
memory.write(address, &status)?;
```

The crate never returns a reference to guest memory. Another vCPU could change the value between the
check and the use, which is a common source of security bugs in VMMs. `read` returns a copy, so the
checked value is the used value.

**Concurrent access.** The guest can give one buffer to two devices, whose threads then copy the
same bytes at the same time. All copies therefore consist of atomic accesses to words of 8 bytes, and
to single bytes at the ends of a range. In Rust, a race between ordinary or volatile accesses would
be undefined behaviour. The atomic accesses have relaxed ordering, and compile to ordinary load and
store instructions. The indexes of the virtqueues have acquire and release ordering.

**Bulk data.** The contents of disks and network packets are not copied through Kiln. `IoBuffers`
validates the addresses of a request and builds the list for a system call. The kernel then
transfers the data directly between the file and the guest memory.

**Content that arrives later.** A guest from a snapshot can start before its memory is loaded. The
memory comes from one of two sources:

- *A mapped snapshot file.* The kernel reads each page at its first access. All guests from the same
  snapshot share the pages that they only read.
- *`WithheldMemory`*, based on `userfaultfd`. The crate `kiln-paging` provides the pages, for
  example from a server.

**Records of changes.** An incremental snapshot contains only the pages that changed. KVM records
the writes of the guest, and this crate records the writes of Kiln's devices. The back ends of
vhost-user devices are other processes. They record their writes in a file that they share with this
crate ([0250](../../docs/decisions/0250-write-log-of-vhost-user-back-ends.md)).

**The memory as a file.** Snapshots, streams and restores use a single file format: all ranges
consecutively, with holes for zeros. To find the pages that the guest has never used, Kiln asks the
kernel for the page table of the process. This takes 20 µs for a guest with 512 MiB. Reading the
memory would take 45 ms. On macOS, `mincore` also reports compressed and swapped pages, and
`mach_vm_region` reports the parts that are mapped from files.

**A frozen copy.** On macOS, `GuestMemory::frozen_copy` maps the memory a second time with
copy-on-write (`mach_vm_remap`). The guest can continue at once, and a snapshot of the copy remains
consistent. The call takes 7 to 20 µs for 64 MiB with few used pages, and about 0.5 µs more for each
used page of 16 KiB (Apple M4). Linux has no such call within a process. Kiln forks the process or
protects the pages there.

**Copies for the children of a fork.** On Linux, a child inherits the memory. On macOS, another
process creates the children ([0267](../../docs/decisions/0267-snapshots-on-macos.md)).
`GuestMemory::copies_to_send` returns a right of the Mach kernel to a copy-on-write copy of each
region (`mach_make_memory_entry_64` with `MAP_MEM_VM_COPY`). The other process maps the copies with
`GuestMemory::replace_with_copies`, and its children inherit them.

**Attached files.** A guest can access a file as memory (virtio-pmem). `GuestMemory::attach_files`
maps the files behind RAM and the hotplug range, each at the first free multiple of 1 GiB. An
attached file is not RAM: it is not in a snapshot, and Kiln never frees its pages. Devices can still
read and write it, because a program of the guest can use a mapped file as the buffer of a disk
request. The virtqueues themselves must be in RAM.

Files can be attached and detached while the guest runs. `GuestMemory::detach_file` removes a file
from the guest addresses at once, but a disk request that began earlier can still transfer data.
Each user of the mapping therefore owns a reference to it (`AttachedFile`): the list of attached
files, the hypervisor, vhost-net and each buffer list. The last one unmaps the file.

**Returned memory.** The guest returns pages that it does not use, for example through the balloon.
Linux frees such pages at once, and the next access finds zeros. macOS frees them only when the host
needs memory, and keeps their content until then. Kiln therefore zeroes them first, so that
snapshots omit them ([decision 0267](../../docs/decisions/0267-snapshots-on-macos.md)). Pages that
must contain zeros are cleared explicitly on both systems.

**Hotplug.** The addresses for additional memory are reserved from the start, in blocks. An access
to an unplugged block fails like any other address outside RAM.

## How it fails

**An invalid address from the guest** is an error of the device request. The device reports the
error to the guest, and the VM continues.

**A snapshot file that is truncated while it is mapped** is the most difficult case. The kernel
sends the signal `SIGBUS` to the thread that accesses a missing page, which normally kills the
process. Kiln handles it in these steps:

```mermaid
sequenceDiagram
    participant device as Device thread
    participant handler as Signal handler
    participant control as Control thread
    device->>handler: access to a lost page (SIGBUS)
    handler->>handler: record the loss
    handler->>handler: map a page of zeros
    handler->>control: signal
    handler-->>device: continue
    device->>device: check the record before any output
    control->>control: stop the VM (KILN-E0505)
```

The device could now read zeros instead of the real data. It therefore checks for a loss after it
has read the memory and before it writes anything to a disk or a network. Wrong data never leaves
the VM. An attached file is handled in the same way.

**A vCPU does not always cause this signal.** On x86-64, KVM can repeat the access forever, and the
guest hangs. The control thread therefore calls `check_file_sizes` every 5 s while the guest runs,
and stops the VM if a file is smaller than at the time of its mapping
([0219](../../docs/decisions/0219-size-checks-of-mapped-files.md)).

**macOS behaves differently.** A private mapping keeps the old content of a file that is truncated
or overwritten later, also for pages that nobody has read yet (observed on macOS 26.5). The signal
handler remains for errors of the disk. Hypervisor.framework does not follow a mapping that is
replaced: the guest would keep the old memory. `GuestMemory::clear` therefore writes zeros to the
used pages of a lazily restored guest, instead of mapping new memory.

**A host without memory** cannot be handled here. The kernel kills a process if no memory is left,
as for any other VMM.

## Compared with Firecracker and Cloud Hypervisor

Both use the crate [`vm-memory`](https://github.com/rust-vmm/vm-memory) of the rust-vmm project. Its
accesses are checked too. It copies up to 8 bytes with volatile accesses, and more with an ordinary
memory copy.

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Guest memory code | this crate | `vm-memory` 0.18 | `vm-memory` 0.18 |
| Transparent huge pages | by default | optional | by default |
| Reserved huge pages | reserved at the start | not reserved, so a shortage can end a running VM | reserved at the start |
| Allocation before the start | optional | no | optional |
| Private file mapping for a restore | yes | yes | yes |
| I/O between a device and a file in guest memory | yes | no | no |
| Truncated snapshot file | the VM stops with an error code | the handler for `SIGBUS` ends the process with exit code 149 | no handler for `SIGBUS` |
| Reference to guest memory in the interface | no | volatile slices | volatile slices |

## Code map

| File | Contents |
|---|---|
| `guest_memory.rs` | `GuestMemory`: all RAM of a guest |
| `guest_memory/access.rs` | reads and writes by guest address |
| `guest_memory/creation.rs` | the creation of the RAM from a layout |
| `guest_memory/content.rs` | whether the content is present, missing or lost |
| `guest_memory/whole_file.rs`, `whole_file/writing.rs`, `whole_file/streaming.rs`, `whole_file/page_runs.rs` | the memory as a file or a stream, without its pages of zeros |
| `guest_memory/plugging.rs`, `plugged_blocks.rs` | hotplug |
| `guest_memory/attached_files.rs` | files that the guest accesses as memory |
| `guest_memory/file_sizes.rs` | the detection of truncated files without an access |
| `guest_memory/frozen_copy.rs` | the copy-on-write copy within the process, on macOS |
| `guest_memory/sent_copy.rs` | the copies for another process, on macOS |
| `guest_memory/huge_pages.rs`, `mapping/huge_pages.rs` | the repair of huge pages that a fork has split |
| `guest_memory/residency.rs` | the amount of memory that the host has provided, and its allocation in advance |
| `layout.rs` | the addresses of RAM on each architecture |
| `backing.rs` | private memory with a choice of pages, a memfd with small or reserved pages, or an existing file |
| `mapping/allocation.rs` | the pages of private memory |
| `mapping/instruction_cache.rs` | instruction caches of aarch64 after a write of a debugger |
| `mapping.rs`, `mapping/` | `mmap`, file mappings and the signal handler |
| `host.rs`, `host/linux.rs`, `host/macos.rs` | the operations that differ between the systems: advice on pages, memory files and page sizes |
| `host/macos/address_space.rs` | the calls of the Mach kernel |
| `host/macos/mappable_file.rs` | private mappings of the parts of a file |
| `absent.rs` | the replacements on macOS for the parts that need Linux |
| `mapping/shared_copy.rs` | copies with atomic accesses |
| `host_range.rs`, `io_buffers.rs` | validated ranges for system calls |
| `address_range.rs` | the location of guest memory in the VM process |
| `device_memory.rs` | the mapping of registers of a passed-through device |
| `written_pages.rs` | the record of Kiln's writes |
| `synchronization.rs` | the primitives for shared state, which the concurrency models replace |
| `shared_write_log.rs` | the log for the writes of other processes, such as vhost-user back ends |
| `page_use.rs`, `present_pages.rs` | queries of the page table |
| `mapping/reclaim.rs` | the return of unused pages to the host |
| `mapping/resident_pages.rs` | the resident and the used memory without the page table, for forked processes |
| `fault_file.rs`, `withheld_memory.rs` | `userfaultfd` |
| `data_search.rs` | the search for data in the sparse files of a chain of snapshots |
| `joined_parts.rs` | fewer disk requests for a file with many small parts |
| `joint_sync.rs` | syncs in the background, and of two files with one flush |

## Tests

```bash
cargo test -p kiln-memory     # on Linux or macOS
cargo xtask test          # also the tests that require privileges
cargo xtask prove
RUSTFLAGS="--cfg loom" cargo test -p kiln-memory --test '*_model'
```

- A property test compares random accesses with the same accesses to an array.
- Tests truncate a mapped file, and check that the loss is reported and the process survives.
- The copy functions have tests that can run under Miri, which detects undefined behaviour. One of
  them copies the same bytes in three threads at once.
- `tests/written_pages_model.rs` checks with [loom](https://github.com/tokio-rs/loom) that a live
  snapshot copies each page again that a device has written during the copy.
  `tests/shared_write_log_model.rs` checks the same for the writes of a vhost-user back end, also if
  it ends between a write and its entry in the log.
- The fuzz targets of the devices cover access with invalid addresses.
- The modules `proofs` prove with Kani that a range for a system call is entirely in one region, for
  every layout of three regions and every address. Further proofs cover copies of up to 16 bytes,
  the blocks of hotplugged memory, and the guest address of an access to withheld memory.

## Decisions

- [0028](../../docs/decisions/0028-private-guest-memory.md): private memory with huge pages
- [0052](../../docs/decisions/0052-restored-memory-comes-when-it-is-wanted.md) and
  [0069](../../docs/decisions/0069-a-snapshot-is-mapped-as-memory.md): lazy restore
- [0084](../../docs/decisions/0084-memory-that-grows.md): memory hotplug
- [0090](../../docs/decisions/0090-pages-that-were-only-read.md): pages that were only read
- [0107](../../docs/decisions/0107-live-memory-copy-for-snapshots.md): live memory copy
- [0164](../../docs/decisions/0164-concurrent-syncs-of-a-snapshot.md): concurrent syncs of a
  snapshot
- [0173](../../docs/decisions/0173-incremental-snapshots-on-cloud-volumes.md): incremental snapshots
  on cloud volumes
- [0138](../../docs/decisions/0138-huge-pages-and-prefaulting.md): reserved huge pages and
  prefaulting
- [0170](../../docs/decisions/0170-huge-pages-for-loaded-memory-on-aarch64.md): huge pages for
  loaded memory on aarch64
- [0172](../../docs/decisions/0172-repair-of-huge-pages-after-a-fork.md): repair of huge pages after
  a fork
