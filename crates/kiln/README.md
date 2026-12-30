# kiln

Kiln virtual machine monitor for KVM and Hypervisor.framework: the program that users install.

**Runs in** every Kiln process · **`unsafe`** only for the allocator and the entry point · **Linux
on x86-64 and aarch64**, and macOS on Apple silicon with fewer features

## The problem

Firecracker consists of a VMM and a separate jailer, and has no command-line client: users write
HTTP requests to a socket. Cloud Hypervisor consists of a VMM and a separate client. In both cases,
users write their own tools to start VMs in the background, to list them, and to remove their files.

Kiln is one static program for all of these tasks. It requires no daemon and no libraries on the
host. Only userspace networking requires another program, `passt`, or `gvproxy` on macOS:

| | Programs | Total size on x86-64 |
|---|---|---:|
| Kiln 1.0.0 | `kiln` | 6.8 MB |
| Firecracker 1.19 | `firecracker`, `jailer` | 6.3 MB |
| Cloud Hypervisor 55 | `cloud-hypervisor`, `ch-remote` | 8.8 MB |

## Background

**Virtual machine monitor.** KVM is part of the Linux kernel. It executes guest code directly on the
processor, but provides no disks, no network and no firmware. A virtual machine monitor (VMM) is the
program that creates a VM through KVM, and emulates these parts.

**One process per VM.** Each VM has its own VMM process. If a guest finds a vulnerability in the
VMM, it gains control of this process only, not of the processes of other VMs. The kernel isolates
the processes from each other.

**Static program.** A dynamically linked program requires matching libraries on the host. A static
program contains all of its code, and runs on any distribution.

## How it works

The same program has several roles, depending on the command:

```mermaid
flowchart LR
    user["user or SDK"] --> client["<b>client</b><br>kiln ps, kiln exec,<br>kiln fork …"]
    client -->|"API socket"| web["<b>VMM</b><br>VM web"]
    client -->|"API socket"| db["<b>VMM</b><br>VM db"]
    remote["remote client"] -->|TLS| gateway["<b>gateway</b><br>kiln expose"]
    gateway -->|"API socket"| web
```

- **VMM:** `kiln run`, `kiln serve` and `kiln jail` create a process for one VM.
- **Client:** commands such as `kiln ps` and `kiln stop` find the VMs of the user in the runtime
  directory, and send requests to their API sockets.
- **Gateway:** `kiln expose` accepts TLS connections from other hosts, and forwards them to an API
  socket. The process of the VM never has access to the private key.

This crate contains only the entry point and the allocator. The command line is in
[`kiln-command-line`](../kiln-command-line), and the VMM in [`kiln-vmm`](../kiln-vmm). The
separation affects the size and the speed of the program: the compiler optimizes this crate and the
code for running guests for speed, and the command line for size.

**Allocator.** Kiln uses `dlmalloc` instead of the allocator of musl. The allocator of musl returns
freed memory to the kernel immediately, which caused about 130 system calls during the start of a
VM. In the measurements for decision 0034, the median startup time decreased from 11.1 ms to 8.4 ms,
at the cost of 0.26 MiB per VM.

**Forks.** `kiln fork` creates child VMs with the system call `fork`. The child process contains
only the thread that made the call. Another thread could hold the lock of the allocator at this
moment, and the child would wait for this lock forever. `main` therefore prepares the allocator for
forks before the process has a second thread.

## How it fails

- **A command fails:** the program prints the error with its code, and returns an exit code for the
  type of error. `kiln explain CODE` prints the cause and the fix.
- **A VMM process crashes:** it prints a report and exits. Other VMs are not affected.
- **A VMM process is killed:** the files of the VM remain in the runtime directory. `kiln ps` lists
  the VM as stopped, and `kiln start` and `kiln rm` still work. The same applies after a restart of
  the host.

## Comparison

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Processes per VM | 1, and 1 per shared directory or userspace network | 1 | 1, and 1 per shared directory |
| Client | the same program | none | `ch-remote` |
| Jail | `kiln jail` | separate program | none |
| List of all VMs of a user | `kiln ps` | no | no |
| Remote access | `kiln expose` | no | no |

## Code map

| File | Contents |
|---|---|
| [`src/main.rs`](src/main.rs) | the entry point |
| [`src/allocator.rs`](src/allocator.rs) | the global allocator |
| `tests/run/` | foreground VMs and the terminal |
| `tests/background/` | background VMs: lifecycle, snapshots, forks, networks, guest agent, upgrades from earlier releases |
| `tests/run_on_macos/` | VMs on a Mac, their networks and shared directories, and the errors for features that require Linux |
| `tests/serve.rs`, `tests/expose.rs` | the API, locally and over TLS |
| `tests/jail` | the restrictions of a jailed process |
| `tests/crashes.rs` | fatal signals and failed allocations |

## Tests

The integration tests run this program with real Linux guests, so they require a host with KVM:

```bash
cargo xtask test
```

`tests/run_on_macos/` runs on a Mac with macOS 26, and needs the kernel and the root file system for
aarch64 of `cargo xtask guest`. The tests of networks also need `gvproxy` in `PATH`:

```bash
KILN_LAB_DIRECTORY=$PWD/.lab cargo test -p kiln --test run_on_macos -- --ignored
```

## Decisions

- [0027](../../docs/decisions/0027-vms-in-the-background.md): background VMs without a daemon
- [0034](../../docs/decisions/0034-the-allocator.md): the allocator
- [0045](../../docs/decisions/0045-a-small-program.md): size optimization for run-once code
- [0046](../../docs/decisions/0046-the-api-over-a-network.md): the API over a network
- [0058](../../docs/decisions/0058-a-forked-vm-is-a-forked-process.md): fork through the system call
  `fork`
