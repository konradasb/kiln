# Crash dumps

A crash dump contains the memory of a guest and the registers of its vCPUs. With a dump, a debugger
can show what the guest kernel was doing. The guest needs no preparation:

```console
$ kiln dump web web.core
$ crash vmlinux web.core
crash> bt
PID: 398      TASK: ffff8b0701a09900  CPU: 1    COMMAND: "sh"
 #0 [ffffd2054035fa98] sysrq_handle_crash at ffffffff838bc74a
 #1 [ffffd2054035faa0] __handle_sysrq.cold at ffffffff83caf897
 #2 [ffffd2054035fad0] write_sysrq_trigger at ffffffff838bd2d9
 …
```

The dump is an ELF core file, the format of kdump and QEMU. `crash` 8.0.6 and `drgn` 0.0.31 were
tested with the kernel 6.12 of Debian 13 in the guest.

## On request

`kiln dump VM FILE` writes a dump of a running or paused VM.

- **The guest runs while its memory is copied**, except for a short pause. The dump contains the
  state at that pause. The copy works as for [snapshots](snapshots.md).
- **The file has the size of the guest memory**, but unused memory takes no disk space. Preserve the
  holes when you copy the file, for example with `cp --sparse=always`.
- **An existing file is not replaced.** After an error or Ctrl-C, no file remains.
- **A dump does not affect snapshots.** The next incremental snapshot has the same parent as without
  the dump.

With `-` as the file, the command writes the dump to standard output, without the unused memory. The
VM is then paused until the reader has consumed the dump. If the reader accepts no data for 5
minutes, the command fails and the VM resumes:

```bash
kiln dump web - | zstd > web.core.zst
```

A [remote VM](remote-access.md) is also paused until all data has arrived. The file is on the host
of the client.

## On a panic of the guest

With `lifecycle.panic_dump`, Kiln writes a dump when the kernel of the guest panics:

```toml
[lifecycle]
panic_dump = "/var/crash/web.core"
```

1. The guest is paused as soon as its kernel reports the panic. A kernel that resets the machine at
   once is also dumped completely.
2. Kiln writes the dump.
3. The VM stops if `lifecycle.on_panic` is `stop`. Otherwise the guest continues, and then halts or
   reboots as its parameter `panic=` requires.

These rules apply to the file:

- **Kiln creates the file with the VM**, because a confined process cannot open files. The file is
  empty until the first panic.
- **The file contains the dump of the last panic.** A dump replaces the previous one, even after a
  reboot. If a dump fails, for example because the disk is full, the file is empty. Kiln's log
  contains the reason, and a [metric](metrics.md#results-of-operations) counts the failure.
- **Each VM needs its own file.** Kiln locks it, and refuses a second VM with
  [KILN-E0424](errors.md#kiln-e0424). A VM that is restored next to the original one needs a new
  path. Children of a [fork](forks.md) have no file, and write no dump.
- **A snapshot in progress is cancelled** by the panic if its memory is not complete yet.

**The guest needs a driver for the pvpanic device**, `CONFIG_PVPANIC` with `CONFIG_PVPANIC_MMIO`.
Debian 13 loads it as a module, so a panic early in the boot is not reported. Without the driver, a
panic looks like a reboot, and there is no dump.

A [snapshot at the panic](snapshots.md#snapshots-at-a-panic) can be restored, and also contains the
disks and the state of the devices. `kiln dump` writes a dump of the restored VM. A VM can have a
snapshot or a dump at a panic, but not both.

A guest with kdump saves a dump itself. Both work together, if `on_panic` is `continue`.

## Debuggers

The debugger needs the uncompressed kernel of the guest with its debug information, `vmlinux`. For
a distribution, it is in a separate package with exactly the version of the kernel:

| Distribution | Package |
|---|---|
| Debian | `linux-image-VERSION-dbg` |
| Ubuntu | `linux-image-VERSION-dbgsym` |
| Fedora, Rocky Linux | `kernel-debuginfo` |

A kernel of your own needs `CONFIG_DEBUG_INFO` for the debug information and `CONFIG_VMCORE_INFO` in
the guest, which `CONFIG_KEXEC` or `CONFIG_CRASH_DUMP` selects. If the memory does not contain this
information (`VMCOREINFO`), `kiln dump` prints a warning, because debuggers may not recognise the
dump.

```console
$ drgn -c web.core -s vmlinux
>>> prog.crashed_thread().stack_trace()
```

After a panic, `crash` may warn that the note of a vCPU is invalid. The kernel has marked the other
vCPUs as offline, and `crash` then expects no registers for them. The stack traces are correct.

## Security

- **A dump contains all secrets in the memory of the guest**, such as keys and passwords. Only the
  user of the client can read the file.
- **A dump is untrusted data.** The guest controls its memory. Open the dump of an untrusted guest
  only where a compromised debugger does no harm, for example in another VM.
- **A guest can cause panics in a loop** if `on_reboot` is `restart`. Each panic writes a dump of up
  to the size of the memory to the same file.

## API

`POST /v1/vms/{vm}/dumps` writes a dump. The feature `dump` announces it. The client sends the open
file with the request, as for a [snapshot](snapshots.md#api):

| Request | Dump |
|---|---|
| `{ "file": { "fd": 0 } }` | in an empty regular file. The guest runs while its memory is copied |
| `{ "stream": { "fd": 0 } }` | to a pipe, a stream socket or a regular file. The VM is paused |
| `{ "stream": {} }` | as the response, of the type `application/x-coredump`. This also works [over the network](remote-access.md) |

The response to the first two requests contains the release of the guest kernel, if the memory
contains it: `{ "kernel": "6.12.122+deb13-cloud-amd64" }`. The end of the connection cancels the
dump. The connection also closes after an error, so a dump in the response is complete only if its
size equals the end of its last segment.

The SDKs have a method that writes a dump to a new file, including a dump of a VM on another host:
`create_dump` in Python and Rust, `CreateDump` in Go and `createDump` in TypeScript.

## Comparison

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| Dump on request | yes, on x86-64 and aarch64 | no | on x86-64, with the build option `guest_debug` |
| Guest during the dump | runs, except for a short pause | | paused |
| Dump on a panic | yes | no | no |
| Dump to a pipe | yes | no | no |

## Internals

| Crate | Content |
|---|---|
| [`kiln-core-file`](../crates/kiln-core-file/README.md) | the ELF core file |

Decision records:

- [0188](decisions/0188-crash-dumps.md): Crash dumps
