# kiln-debugger

GDB remote protocol for debuggers of a guest kernel.

**Used by** `kiln-vmm`, `kiln-hypervisor` · **Runs in** the control thread · **No `unsafe`**

## The problem

A debugger such as GDB can stop a program, read its variables and execute it line by line. For the
kernel of a guest, the VMM has to do this work, because the kernel cannot be stopped from inside.
GDB sends commands to the VMM, and the VMM carries them out with the help of KVM.

The commands are simple, but a correct debugger is not: the kernel has several CPUs and page tables
of its own, receives interrupts in the middle of a step, and may use breakpoints itself. This crate
contains all of this work without access to KVM, so it is tested without a VM.

## Background

**The remote protocol** consists of short texts with a checksum. GDB sends a command, and receives
one reply:

| Command | Meaning | Reply |
|---|---|---|
| `$g#67` | read all registers | the values, in hexadecimal digits |
| `$mffffffff81000000,40#…` | read 64 bytes of memory | the bytes |
| `$Z0,ffffffff81000100,1#…` | set a breakpoint | `OK` |
| `$vCont;c#a8` | continue | nothing until the next stop, for example `T05swbreak:;thread:2;` |
| the byte 3 | stop the guest (Ctrl-C) | the report of the stop |

**A software breakpoint** is a special instruction in the place of the original one. It causes an
exception, which KVM passes to the VMM. Any number is possible.

**A hardware breakpoint** is an address in a register of the processor. It needs no change of the
memory, and can also stop at reads and writes of data. It is then called a *watchpoint*. x86-64 has
4 such registers.

**A page table** translates the virtual addresses that the debugger uses to physical ones. It is a
tree in the memory of the guest, with a depth of up to 5.

## How it works

```text
 bytes from GDB ──► Session ──► Request: run, pause, detach, kill ──► kiln-vmm
                     │   ▲
    bytes to GDB ◄───┘   └───── stopped: traps of the vCPUs ◄──────── kiln-vmm
                     │
                     └── Guest (trait): registers and physical memory of the stopped VM
```

- **`Session` is a state machine.** It performs no input or output, and never waits. Its caller
  passes bytes and events to it, sends its output and carries out its requests.
- **Breakpoint instructions are in the memory only while the guest runs.** `Request::Run` is
  returned after they have been written, and `stopped` removes them first. The memory of a stopped
  guest is therefore always the original one. If the guest has overwritten a breakpoint, for example
  with a new module, its data stays.
- **A breakpoint without memory uses the hardware.** The address of a kernel function has no
  translation before the kernel has enabled paging. The next stop tries the software breakpoint
  again.
- **The first stop report wins.** Several vCPUs can reach a trap at the same time. GDB expects one
  report. A breakpoint is reached again after the next continuation. An access to watched data on
  x86-64 is not repeated, so the session keeps its report for the next continuation.
- **Traps of the guest go back.** The guest can contain breakpoint instructions of its own. On
  x86-64, KVM injects the exception. On aarch64, `exception_entry` changes the registers as the
  processor does. If the debugger detaches first, `detach` returns each pending `#DB` to the caller,
  which injects it before the guest continues. A pending `#BP` needs no injection, because the vCPU
  executes its `int3` again.
- **A step on aarch64 masks the interrupts.** A step would otherwise end in the handler of the timer
  each time. The session restores the mask after the step, and does not change it for instructions
  that read or write the mask. On x86-64, KVM blocks the interrupts.

## How it fails

- **The page tables are invalid or cyclic.** The format determines the number of steps, so a walk
  always ends. An address without memory is an error for GDB, and the session continues.
- **GDB sends an unknown command.** The reply is empty, as the protocol requires.
- **GDB sends a packet beyond the limit of 16 KiB without an end, or does not read its replies.** The session ends in the
  first case, and processes no more commands in the second one. The use of memory is limited in both.
- **All hardware registers are in use.** GDB receives an error with this reason.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Protocol | this crate | the crate `gdbstub` | the crate `gdbstub` |
| Breakpoints | software, hardware, watchpoints | software, hardware | hardware |
| Wait for the guest | events | busy loop | busy loop |

## Code map

| File | Contents |
|---|---|
| `session.rs`, `session/` | the session: `answers` to commands, `resumption` and `traps` |
| `session/monitor.rs` | the commands of `monitor` |
| `packet.rs`, `hexadecimal.rs` | the framing and the checksums |
| `command.rs` | the parser of the commands |
| `registers.rs`, `registers/`, `target_description.rs` | the registers of each architecture, and their description for GDB |
| `translation.rs`, `translation/` | the page-table walk |
| `stopped_guest.rs` | registers and virtual memory of a stopped guest |
| `breakpoints.rs` | the placement of all breakpoints |
| `exception_entry.rs`, `interrupt_mask.rs` | the aarch64 exception entry, and the instructions that use the interrupt mask |

## Tests

```bash
cargo test -p kiln-debugger
```

- The unit tests use a simulated guest with registers and memory. Property tests pass arbitrary
  packets and page tables.
- The fuzz target `debugger` runs whole sessions with arbitrary commands, traps and memory.
- `crates/kiln-vmm/tests/linux_guests/debugging.rs` debugs a Linux guest.

## Design decisions

- [0190](../../docs/decisions/0190-gdb-stub.md): the session over the API, the custom
  implementation, and the interaction with the lifecycle of a VM
