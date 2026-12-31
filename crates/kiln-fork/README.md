# kiln-fork

Process fork for live VM forks, with an explicit list of what the child inherits.

**Used by** `kiln-vmm`, `kiln-block`, `kiln-file-server`, `kiln-image-store`,
`kiln-trace-exporter` · **Uses** `kiln-unix-socket` · **`unsafe`** in `process.rs`,
`linux.rs`, `macos.rs` and `port_channel.rs`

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
  closes all others, on Linux with one `close_range` call for each gap in the list. macOS has no such
  call, so the child requests the list of its files there and closes them one by one.
- **The locks of the standard streams** are taken before the fork, so no other thread can hold them.
- **A panic** in the child ends the child with exit code 101. It does not unwind into the caller.
- **`forget_children`** tells the kernel to remove children as soon as they exit. Other programs
  inherit this setting through `exec`, so `kiln` starts with `remember_children`, which undoes it.

**The caller's part.** The function is `unsafe`, because the caller has to guarantee two things: the
child uses no file outside the list, and it takes no lock that another thread can hold. `kiln-vmm`
brings all threads of the VM to rest before it forks.

**On macOS,** a process that was forked from that of a VM cannot create a VM, because
Hypervisor.framework keeps its state from before the fork. A forkable VM therefore forks a helper
before it uses the framework, and the helper forks the children later
([0267](../../docs/decisions/0267-snapshots-on-macos.md)). The memory of the guest reaches the
helper as a right of the Mach kernel. Neither a fork nor a Unix socket transfers such rights, except
for the ports that receive the exceptions of a process. `port_channel.rs` uses one of these ports to
connect both processes.

**The allocator and the logger** belong to the program that uses Kiln's crates. A child that finds
one of their locks taken would wait forever. The functions that start a server therefore call
`check_threads` before the fork. It succeeds in two cases:

- The process has only one thread, so no other thread can hold a lock.
- The program has called `allow_forks_with_threads`. This function is `unsafe`, because the program
  guarantees with it that its allocator and its logger support forks. `kiln` does so at its start.

In all other cases, the start of the server fails with an error that names the function
([0232](../../docs/decisions/0232-forks-of-a-program-with-threads.md)).

### Servers for a family of VMs

A confined VM needs a server process for some tasks, such as the
[ring server](../kiln-block/README.md). All forks of the VM share this server, each over a
connection of its own. Every connection and every file that the server keeps for a request counts
towards the server's limit of open files. A guest that has taken over its VM process could use up
all of them.

`SharedOpenFiles` divides the files. A child of the first VM and all of its own descendants form a
*branch*, which can use as many files as remain for all other VMs. One branch can thus use at most
half of the files, and two branches a third each. The first VM can use everything that remains.

## How it fails

- **The kernel cannot create the process,** for example because the control group limits the number
  of processes. `fork` returns an error in the parent, and there is no child.
- **The child cannot close the inherited files.** It reports the error and exits with code 101
  without running the function.
- **The program has several threads and has not allowed forks.** `check_threads` returns an error,
  and nothing is forked.
- **A branch of a family has used its share of the open files.** `SharedOpenFiles::allow` returns
  `false`, and the server refuses the connection or the request. Other VMs continue.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 cannot fork a running VM. A clone with these VMMs is a
restore from a snapshot on disk, in a new process.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | exports |
| `process.rs` | `fork`, `forget_children` and `remember_children` |
| `process_end.rs` | `end_of`: a file that becomes readable when a process ends |
| `linux.rs`, `macos.rs` | the open files and the threads of a process |
| `port_channel.rs` | on macOS, a channel that transfers Mach rights to a forked process |
| `open_files.rs` | `SharedOpenFiles`: the division of a server's open files among the VMs of a family |
| `threads.rs` | `check_threads` and `allow_forks_with_threads` |

`crates/kiln-vmm/src/machine/forking.rs` forks a VM with this crate, and
`crates/kiln-file-server/src/process.rs` forks the server of a shared directory.

## Tests

```bash
cargo test -p kiln-fork
```

- A child with 20 inherited pipes has only the two that it was given, and its writes to memory do
  not reach the parent.
- The file for the end of a process becomes readable only when the process ends.
- A panic in the child does not reach the parent.
- After `forget_children`, a wait for a child fails until `remember_children`.
- `check_threads` fails in a process with two threads until the program has allowed forks, and
  succeeds in a child, which has one thread.
- A branch can use half of the open files of a server, and a second one half of the rest.
- On macOS, a child receives rights through a port channel and uses them, a child of the child can
  have a channel of its own, and a message to an ended child is an error.
- 200 children write to standard error while two other threads hold its lock most of the time.

## Design decisions

- [0058](../../docs/decisions/0058-a-forked-vm-is-a-forked-process.md): live forks with `fork`, and
  the measured alternatives
- [0108](../../docs/decisions/0108-fork-latency.md): the latency of a fork
- [0232](../../docs/decisions/0232-forks-of-a-program-with-threads.md): forks of a program with
  several threads
