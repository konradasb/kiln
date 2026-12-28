# Debugging a guest kernel

GDB attaches to the kernel of a VM. The VM needs no option, no port and no preparation, and can
already be running:

```console
$ gdb vmlinux -ex 'target remote | kiln debug web'
0xffffffff81cd7cef in pv_native_safe_halt ()
(gdb) hbreak __x64_sys_execve
Hardware assisted breakpoint 1 at 0xffffffff81616a90
(gdb) continue

Thread 1 hit Breakpoint 1, 0xffffffff81616a90 in __x64_sys_execve ()
(gdb) info threads
  Id   Target Id         Frame
* 1    Thread 1 (vCPU 0) 0xffffffff81616a90 in __x64_sys_execve ()
  2    Thread 2 (vCPU 1) 0xffffffff81cd7cef in pv_native_safe_halt ()
(gdb) detach
```

GDB starts `kiln debug`, which connects it to the VM. The VM is paused at first. Each vCPU is a
thread of GDB: `info threads` lists them, and `thread 2` selects the second one.

## The kernel

GDB needs the uncompressed kernel of the guest, `vmlinux`. Without debug information, as in the
example, GDB knows only the names of functions. Source lines, arguments and variables need a kernel
with debug information:

- **For a distribution**, it is in a [separate package](crash-dumps.md#debuggers) with exactly the
  version of the kernel.
- **A kernel of your own** needs `CONFIG_DEBUG_INFO_DWARF_TOOLCHAIN_DEFAULT`. With
  `CONFIG_GDB_SCRIPTS`, it also has commands for GDB such as `lx-ps` and `lx-dmesg`.

**The addresses must match.** A `bzImage` moves itself to a random address at boot, and GDB then
finds no function. Start the VM with the kernel argument `nokaslr`:

```bash
kiln run --detach --name web --kernel bzImage --disk root.ext4 --extra-arguments nokaslr
```

A `vmlinux` on x86-64 and every kernel on aarch64 need no argument, because Kiln loads them at the
address for which they were linked.

If the VM is already running without this argument, find the offset in the guest, and tell GDB:

```console
$ kiln exec web -- grep ' _text$' /proc/kallsyms
ffffffff9a600000 T _text
$ nm vmlinux | grep ' _text$'
ffffffff81000000 T _text
$ gdb -ex 'symbol-file vmlinux -o 0x19600000' -ex 'target remote | kiln debug web'
```

## Breakpoints

| Command | Kind | Limit |
|---|---|---|
| `break` | software: an instruction in the memory of the guest | none |
| `hbreak` | hardware: a register of the processor | 4 on x86-64, usually 6 on aarch64 |
| `watch`, `rwatch`, `awatch` | hardware: stops at a write, a read, or both | shared with `hbreak` on x86-64, usually 4 on aarch64 |

- **On x86-64, the processor cannot detect reads alone.** Kiln refuses `rwatch`; use `awatch`.
- **`break` also works before the kernel has enabled paging.** The address has no memory yet, so
  Kiln uses a hardware breakpoint until then. If none is free, GDB prints a message, and the
  breakpoint takes effect at the next stop after its memory exists.
- **A breakpoint applies to all vCPUs** and to all processes of the guest.
- **`stepi`, `step`, `next` and `finish`** run only the requested code, without interrupt handlers.
  The other vCPUs run in the meantime, unless `set scheduler-locking on` is set.
- **Ctrl-C** stops a running guest.

## Debugging from the first instruction

A VM that was created and not started waits for the debugger. `continue` starts it:

```console
$ kiln create --name web --kernel vmlinux --disk root.ext4
$ gdb vmlinux -ex 'target remote | kiln debug web'
(gdb) hbreak start_kernel
(gdb) continue
```

After a reboot of the guest, GDB stops at the first instruction again. The breakpoints remain. On a
panic of the guest, GDB stops with the signal `SIGABRT` before the kernel halts or resets the
machine, if the guest has a [driver for pvpanic](crash-dumps.md#on-a-panic-of-the-guest).

## Memory and registers

Addresses are virtual, and use the page table of the selected vCPU. If this vCPU is in user space,
the addresses of the kernel may be missing there, because Linux hides them (page table isolation).

| Command | Effect |
|---|---|
| `monitor memory physical` | `x` and `print` use physical addresses |
| `monitor memory virtual` | they use virtual addresses again |
| `monitor translate ADDRESS` | prints the physical address of a virtual one |

`info registers` shows the general registers. `print $cr3` and `print $TTBR1_EL1` show system
registers. The floating-point and vector registers are also available: `$st0`, `$xmm0` and `$ymm0`
on x86-64, and `$v0` on aarch64. GDB shows the upper halves of the AVX registers only if the guest
has enabled AVX. The registers of AVX-512, the upper parts of the SVE registers and the predicate
registers are not available.

## The VM during a session

A debugger controls when the guest runs, so Kiln refuses or restricts other requests that affect
this:

| Request | Effect |
|---|---|
| `kiln start`, `resume`, a second debugger | refused with [KILN-E0315](errors.md#kiln-e0315) |
| snapshot, dump, fork, migration, new or removed devices, `kiln reclaim` | refused with KILN-E0315 |
| `kiln pause` | stops the guest, as Ctrl-C does. The VM stays paused after `detach` unless GDB continues it |
| `kiln stop` | shuts down a running guest. While GDB has stopped the guest, only `kiln stop --force` ends the VM |
| a [dump on a panic](crash-dumps.md#on-a-panic-of-the-guest) | is written before GDB reports the panic. A VM with `on_panic = "stop"` stops when GDB continues it |

**After `detach` or `quit`, the guest has its original instructions back, and continues** unless it
was paused before. The same happens if GDB crashes or the connection is lost. `kill` ends the VM.

The events `paused` and `resumed` mark the start and the end of a session, not each breakpoint.
The clocks of the guest continue while it is stopped, as with `kiln pause`.

## LLDB

LLDB cannot use a pipe for this protocol. `socat` makes the session available on a local port:

```bash
socat TCP-LISTEN:1234,bind=127.0.0.1 EXEC:'kiln debug web' &
lldb vmlinux -o 'gdb-remote 1234'
```

Every user of the host can connect to this port and control the guest.

## Limits

- **Breakpoints of the guest itself**, such as those of GDB or `kprobes` inside the guest, still
  work, but each of them pauses the VM for a moment. Hardware breakpoints of the guest have no
  effect during a session.
- **Software breakpoints are visible to the guest** while it runs. A kernel that checks its own code
  detects them. Use `hbreak` with such a kernel.
- **A guest with memory from a [memory server](memory-server-protocol.md)** can delay GDB until the
  missing page has arrived.

## Security

- **A debugger has complete control of the guest**, and can read all of its memory, like every
  other [client of the API](threat-model.md#api-access). It has no access to the host.
- **There is no open port.** `kiln debug` uses the API socket of the VM, and `kiln debug
  https://10.0.0.2:7443` a connection with [mutual TLS](remote-access.md) or an [access
  token](remote-access.md#access-tokens).
- **The guest is untrusted.** Kiln checks its page tables and limits the work for them. GDB also
  reads data from the guest: do not load scripts from an untrusted guest.

## API

`GET /v1/vms/{vm}/debugger` with `Connection: Upgrade` and `Upgrade: kiln-debugger` turns the
connection into one with the [remote protocol of
GDB](https://sourceware.org/gdb/current/onlinedocs/gdb.html/Remote-Protocol.html). The feature
`debugger` announces it. The SDKs return this connection: `Client::debugger` in Rust,
[`Client.Debugger`](sdk/go.md#kiln.Client.Debugger) in Go, and `Client.debugger` in
[Python](sdk/python.md#Client.debugger) and [TypeScript](sdk/typescript.md#debugger).

## Comparison

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Availability | every release binary | build option `gdb`, "not for production use" | build option `guest_debug` |
| Attach to a running VM | yes | no: the socket is set before the start, and the boot waits | the option `--gdb` at the start of the process |
| Software breakpoints | yes | yes | no |
| Hardware breakpoints | yes | yes | yes |
| Watchpoints | yes | no | no |
| Page sizes on aarch64 | 4, 16 and 64 KiB | 4 KiB | 4, 16 and 64 KiB |
| After the debugger detaches | the guest continues | the VM ends | the guest continues |
| Over the network | with mutual TLS or an access token | no | no |

## Internals

| Crate | Content |
|---|---|
| [`kiln-debugger`](../crates/kiln-debugger/README.md) | the remote protocol of GDB |

Decision records:

- [0190](decisions/0190-gdb-stub.md): GDB stub
