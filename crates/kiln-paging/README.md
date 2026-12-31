# kiln-paging

Lazy restore of guest memory from snapshot files or a memory server: a restored VM runs before its
memory is loaded, and each page is loaded on first access.

**Used by** `kiln-vmm` (the pager thread) · **Uses** `kiln-memory`, `kiln-snapshot`,
`kiln-memory-protocol`, `kiln-message-socket` · **Linux only** · **No `unsafe`**

## The problem

A snapshot of a 512 MiB guest holds up to 512 MiB of memory. Reading all of it before the guest
resumes costs time that grows with the guest's size. However, a restored guest that answers one
request touches only a few megabytes. On an Intel Pentium J5040, an eager restore of a 512 MiB guest
with 49 MiB of data in its snapshot took 35.5 ms, and a lazy restore took 13.2 ms ([decision
0052](../../docs/decisions/0052-restored-memory-comes-when-it-is-wanted.md)).

This crate loads only the pages that the guest, a device or Kiln itself accesses, at the moment of
the first access.

## Background: where guest memory lives

If you have only driven a VMM through its API, three facts make the rest of this page clear.

1. **Guest RAM is ordinary memory in the VMM process.** Kiln calls `mmap` once per RAM region and
   hands each address range to KVM as a memory slot. The guest's physical address `0x1000` is
   then some host virtual address such as `0x7f3a_0000_1000` in Kiln's process.
2. **The host kernel fills that memory on first access.** A fresh anonymous mapping holds no pages.
   When a vCPU first touches a guest page, the host takes a page fault and allocates one. This is
   why a VM with 4 GiB of RAM that has used 200 MiB costs the host 200 MiB.
3. **Whoever controls those page faults controls when guest memory is loaded.** Linux offers two
   ways to do this, and this crate uses both:
   - **a file mapping**: the kernel reads the page from a file on fault;
   - **userfaultfd**: the kernel suspends the faulting thread and notifies a handler thread, which
     supplies the page and wakes the faulting thread.

The faulting thread can be a vCPU, a device worker that copies a network packet out of guest
memory, or the kernel itself, inside a `read` system call that writes disk data into guest memory.
All three wait in the same way, so no code path needs a special case for memory that is not loaded
yet.

## Three strategies

`kiln-vmm` tries them in this order. The first that the host and the snapshot support wins.

```mermaid
flowchart TD
    A[restore requested] --> B{memory from a<br>memory server?}
    B -- yes --> S[ServedMemory<br>userfaultfd, pages from the server]
    B -- no --> C{map_files:<br>at most 1024 file parts?}
    C -- yes --> M[Mapped::Whole<br>kernel reads pages from the files]
    C -- no --> D{userfaultfd with<br>UFFDIO_MOVE available?}
    D -- yes --> L[LazyMemory<br>userfaultfd, pages from the files]
    D -- no --> E[eager: read everything<br>before the guest runs]
```

| Strategy | Source of pages | Who loads a page | Pages shared between VMs | Requires |
|---|---|---|---|---|
| `map_files` | snapshot files | host kernel | yes, through the page cache | nothing |
| `LazyMemory` | snapshot files | Kiln's pager thread | no | Linux 6.8, userfaultfd |
| `ServedMemory` | an external memory server | Kiln's pager thread | up to the server | Linux 6.8, userfaultfd |

`eager` is not in this crate: `kiln-vmm` reads the files itself.

### 1. Mapped snapshot files (`map_files`)

The default for a snapshot on disk. Each 2 MiB region of guest memory that has data in the
snapshot is replaced by a private file mapping (`MAP_PRIVATE`) of the snapshot's `memory` file.

- **Reads** are served from the host page cache. Ten guests restored from one snapshot share one
  copy of every page that they only read.
- **Writes** trigger copy-on-write in the host kernel. The writing guest gets a private copy, and
  the file never changes.
- **Regions without data** stay as anonymous memory, which can use huge pages and costs nothing
  until it is touched.

An incremental snapshot stores only the pages that changed since its parent, so the pages of one
guest are spread over several files. `MemoryChain` (from `kiln-snapshot`) resolves each page to the
newest file that holds it. Each switch between files costs one more mapping, a few microseconds of
host time and a slightly slower fault. Above 1024 mappings, or 16,384 on macOS, `map_files` returns
`Mapped::TooManyParts`, and the caller falls back to `LazyMemory`.

### 2. Withheld memory from files (`LazyMemory`)

The fallback for snapshot chains that are too fragmented to map. The guest's memory is registered
with userfaultfd before the guest runs, and a dedicated pager thread serves the faults:

```mermaid
sequenceDiagram
    participant V as vCPU thread
    participant K as host kernel
    participant P as pager thread
    participant F as snapshot files
    V->>K: guest touches 0x3000
    K-->>V: suspended
    K->>P: fault at 0x3000 (userfaultfd is readable)
    P->>F: read the 2 MiB piece around 0x3000
    P->>K: UFFDIO_MOVE from staging memory
    K-->>V: resumed
```

- **The unit of loading is a 2 MiB piece**, the size of a host huge page. One wait on the pager
  costs far more than reading 2 MiB from the page cache, so fewer and larger loads win.
- **Pages are moved, not copied.** The pager reads a piece into separate staging memory, and
  `UFFDIO_MOVE` (Linux 6.8) swaps the page-table entries into the guest's range. This is the only
  userfaultfd operation that keeps a huge page intact.
- **Only the faulting thread waits.** Other vCPUs and devices continue unless they touch a missing
  piece themselves.
- **`provide_until(stop)` runs the loop.** It returns `Progress::Complete` when nothing is missing,
  and `Progress::Stopped` when the `stop` file descriptor becomes readable.

### 3. Memory from a server (`ServedMemory`)

For hosts that keep snapshots elsewhere, for example in object storage or in another machine's
memory. A separate program, the memory server, tells Kiln where each part of guest memory is:

- Kiln connects over a Unix `SOCK_SEQPACKET` socket and sends `hello`.
- The server answers with file descriptors (`provide`) or with `zeros`.
- Kiln reads the data from those descriptors and moves it into place, as `LazyMemory` does.

The protocol is specified in
[`docs/memory-server-protocol.md`](../../docs/memory-server-protocol.md). `sdk/go/memoryserver` is a
Go library for writing a server.

The server is untrusted: it can have bugs, crash or stop answering. The crate enforces these rules:

- **Faulted pages come first.** When a vCPU waits, Kiln sends `want` for that page. Of the pending
  offers, the piece that someone waits for is copied before any other.
- **Flow control.** The server may have at most 64 offers outstanding (`WINDOW`). Kiln reads at most
  128 messages before it serves faults again, so a fast server cannot starve the guest.
- **Timeouts.** A server that leaves a wanted page unanswered for longer than `timeout_ms` ends the
  VM with an error.
- **Restarts.** If a server at a path has selected version 2 of the protocol, Kiln connects again
  after the end of the connection (`Link`). The next server must name the same memory. It learns
  which pieces the guest has, and which ranges threads wait for. Unread offers are dropped, and the
  timeout of a wanted page continues.
- **Validation.** Every message is checked: whole pages, inside guest memory, one file per
  `provide`, unique offer IDs. A violation ends the VM with `ServerError::Rule` and a description of
  the rule that was broken.
- **Sanitised error text.** A server's error message is cut to 500 characters, and control
  characters are removed before it reaches a terminal.

`ServerError` lists every failure. Each converts into `MemoryError::NotSupplied`, which the API
reports as `KILN-E0508`. An unreadable snapshot file is `KILN-E0505`.

## Lost memory never reaches the outside

A snapshot file can be truncated while a VM still loads pages from it, or a server can crash. The
guest must then stop. It must never continue with zeros in place of its data, and no zeros may
leave the VM over a disk, network or vsock device.

- **Mapped files:** a read past the end of a truncated file raises `SIGBUS`. The handler in
  `kiln-memory` records the loss, maps a zero page so that the faulting thread can continue, and
  ends the VM. Firecracker lets the process die on the signal instead. A vCPU does not always cause
  the signal, so the control thread also compares the sizes of the files every 5 s.
- **Withheld memory:** `provide_until` records the loss in `GuestMemory` before it returns the
  error. Faulting threads stay suspended until the VM is torn down.
- **Devices:** before a device sends data out of guest memory, it checks the loss flag. While no
  memory is missing, the check costs one atomic load per request.

## Measured

On an AWS `m7i.metal-24xl` server (Intel Xeon Platinum 8488C, 1 vCPU, 512 MiB guest), medians of 30
interleaved runs ([results](../../docs/benchmarks/aws-intel.md)):

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---:|---:|---:|
| Restore to running guest | **1.54 ms** | 2.63 ms | 4.61 ms |
| Restore to guest answering on vsock | **3.70 ms** | 5.33 ms | 6.90 ms |
| Host memory per guest, 10 guests from one snapshot | **2.66 MiB** | 6.39 MiB | 6.95 MiB |

With a 4 GiB guest, restore to running takes 1.53 ms, so the restore time hardly depends on the
guest's size. Part of Kiln's lead comes from the working-set prefetch in `kiln-vmm`
([decision 0070](../../docs/decisions/0070-a-restore-reads-the-working-set-ahead.md)), not from
this crate.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Lazy restore from a file | private mapping, with a userfaultfd fallback | private mapping | userfaultfd (`ondemand`) |
| Incremental snapshot chains | each page mapped from the newest file | merged by hand into one file first | — |
| External page source | versioned protocol, untrusted server | userfaultfd handshake, unversioned | — |

## Code map

| File | Contents |
|---|---|
| `lib.rs` | public API: `map_files`, `LazyMemory`, `ServedMemory`, `Progress` |
| `mapped_files.rs` | `map_files` and the limit on mappings |
| `lazy_memory.rs` | `LazyMemory`: the userfaultfd loop for snapshot files |
| `pieces.rs` | division of guest memory into 2 MiB pieces; which pieces a snapshot holds |
| `served_memory.rs` | `ServedMemory`: the protocol state machine |
| `served_memory/schedule.rs` | the ranges with waiting threads, the offers, the next piece and the time limit |
| `served_memory/link.rs` | the connection: the agreement with the server, and new connections after a restart |
| `served_memory/destination.rs` | delivery into guest memory, directly or through staging memory |
| `served_memory/missing_parts.rs` | interval set of the byte ranges that are still missing |
| `served_memory/hint.rs` | the `soon` messages built from a recorded working set, and the `present` messages |
| `served_memory/error.rs` | `ServerError` |

The `ioctl` calls for userfaultfd and the `SIGBUS` handler are in `kiln-memory`
(`withheld_memory.rs`, `fault_file.rs`, `mapping/lost_pages.rs`). This crate contains no `unsafe`
code, and the compiler enforces that (`#![forbid(unsafe_code)]`).

## Reading the code without Rust

The code is short and mostly control flow. Five constructs cover nearly all of it:

| Rust | Meaning | Go equivalent |
|---|---|---|
| `Result<T, E>` and `?` | a value or an error; `?` returns the error to the caller | `(T, error)` and `if err != nil { return err }` |
| `Option<T>` | a value or nothing | a pointer that may be `nil` |
| `Arc<T>` | a reference-counted pointer that threads share | a pointer that the garbage collector tracks |
| `impl AsFd` | any type that holds a file descriptor | an interface with `Fd() uintptr` |
| `pub(crate)`, `pub(super)` | visible only inside this crate, or only in the parent module | a lower-case identifier |

`saturating_add` and `checked_add` are arithmetic that cannot overflow. They appear wherever a value
comes from a snapshot file or a server, since neither is trusted.

## Tests

```bash
cargo test -p kiln-paging          # on Linux 6.8 or later
```

- Unit tests restore a small saved guest (`saved_guest.rs`) through every strategy, and check every
  page.
- Property tests (`proptest`) check the piece arithmetic and `MissingParts` against a plain list of
  positions.
- `served_memory/tests.rs` runs a fake server that crashes, stops answering, overruns the window and
  breaks each protocol rule. `served_memory/tests/restarts.rs` replaces it by other servers.
- The fuzz target for server messages is `fuzz/src/memory_server.rs`. Tests with real guests on KVM
  are in `crates/kiln/tests/`.

## Design decisions

- [0052](../../docs/decisions/0052-restored-memory-comes-when-it-is-wanted.md): lazy restore with
  userfaultfd and 2 MiB pieces
- [0053](../../docs/decisions/0053-the-memory-server-protocol.md): the memory server protocol
- [0069](../../docs/decisions/0069-a-snapshot-is-mapped-as-memory.md): snapshot files mapped as
  guest memory
- [0070](../../docs/decisions/0070-a-restore-reads-the-working-set-ahead.md): working-set prefetch
  on restore
- [0229](../../docs/decisions/0229-memory-server-restarts.md): restarts of memory servers
