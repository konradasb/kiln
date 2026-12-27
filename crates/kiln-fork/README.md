# kiln-fork

Process fork for live VM forks, with an explicit list of what the child inherits.

**Used by** `kiln-vmm`, `kiln-file-server` · **Linux only** · **`unsafe`** in `process.rs`

## The problem

A live fork clones a running VM together with its memory. The fastest way to clone memory on Linux
is the oldest: the system call `fork` duplicates a process, and the kernel shares all pages until
one side writes to them. For a VM with 512 MiB of used memory, the call took 0.55 ms (median of 10
rounds, Intel Pentium J5040, [decision
0058](../../docs/decisions/0058-a-forked-vm-is-a-forked-process.md)). A copy of the same memory took
228 ms.

But `fork` is a dangerous call for a process with threads and open devices, such as a VMM. This
crate contains the one safe way in which Kiln uses it.

## Background: `fork` in a process with threads

**Only one thread survives.** The child receives a copy of the whole memory, but only the thread
that called `fork`. All other threads are missing in the child.

**Their locks stay locked.** If another thread held a lock at that moment, for example to write to
the log or to allocate memory, the lock is locked in the child too, and is never released.

**Files stay open.** The child inherits every open file. For the kernel, a tap device or a KVM vCPU
is in use until the last process has closed it. If the parent exits, its devices would stay alive in
the child.

**Zombies.** When a child exits, the kernel keeps its exit code until the parent asks for it. A
parent that never asks collects dead entries in the process table.

## How it works

`fork(kept, child)` starts a function in a new process:

```mermaid
sequenceDiagram
    participant P as parent
    participant C as child
    P->>P: lock standard output and error
    P->>C: fork
    P->>P: unlock, continue
    C->>C: unlock
    C->>C: close all files except the standard ones and `kept`
    C->>C: run the function
    C->>C: _exit with the code that the function returned
```

- **The child never returns to the caller.** The caller's variables still exist in the child's
  memory, including handles of threads that are missing there. If the child dropped them, it would
  wait for these threads forever. It therefore runs one function and then exits. Nothing else is
  cleaned up, and the kernel frees the memory.
- **The files are an explicit list.** The caller names the files that the child needs. The child
  closes all others with one `close_range` call for each gap in the list.
- **The locks of the standard streams** are taken before the fork, so no other thread can hold them.
- **A panic** in the child ends the child with exit code 101. It does not unwind into the caller.
- **`forget_children`** tells the kernel to remove children as soon as they exit.

**The caller's part.** The function is `unsafe`, because the caller has to guarantee two things: the
child uses no file outside the list, and it takes no lock that another thread can hold. `kiln-vmm`
brings all threads of the VM to rest before it forks. Kiln's allocator supports forks.

## How it fails

- **The kernel cannot create the process,** for example because the control group limits the number
  of processes. `fork` returns an error in the parent, and there is no child.
- **The child cannot close the inherited files.** It reports the error and exits with code 101
  without running the function.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 cannot fork a running VM. A clone with these VMMs is a
restore from a snapshot on disk, in a new process.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | exports |
| `process.rs` | `fork` and `forget_children` |

`crates/kiln-vmm/src/machine/forking.rs` forks a VM with this crate, and
`crates/kiln-file-server/src/process.rs` forks the server of a shared directory.

## Tests

```bash
cargo test -p kiln-fork    # on Linux
```

- A child with 20 inherited pipes has only the two that it was given, and its writes to memory do
  not reach the parent.
- A panic in the child does not reach the parent.
- 200 children write to standard error while two other threads hold its lock most of the time.

## Design decisions

- [0058](../../docs/decisions/0058-a-forked-vm-is-a-forked-process.md): live forks with `fork`, and
  the measured alternatives
- [0108](../../docs/decisions/0108-fork-latency.md): the latency of a fork
