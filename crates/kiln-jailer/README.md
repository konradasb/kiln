# kiln-jailer

Jail for a VM process: namespaces, control group, root directory and user.

**Used by** `kiln-command-line`, for `kiln jail` · **Works on** Linux; on
macOS, `kiln jail` fails with an error · **`unsafe`** in `inherited_files.rs`, for one system call

## The problem

A guest that finds a bug in the VMM or in KVM's emulation can take over the VM process. From then on
it has the privileges of that process. Every VM process of Kiln confines its own threads with
seccomp filters and Landlock rules, but the process still belongs to a user of the host, in the
network of the host. A jail adds a second, independent barrier around the process:

| Attempt of an escaped guest | Result in a jail |
|---|---|
| Read `/etc/shadow` or the disk of another VM | The file does not exist |
| Connect to a service on the host's loopback address | The network namespace has no such address |
| Execute a program from a writable directory | The mount forbids execution |
| Use a `setuid` program to become root | The mount ignores `setuid`, and `no_new_privs` is set |
| Signal or trace another process of the host | The user has no other process |
| Allocate all memory of the host, or fork without end | The limits of the control group apply, if the caller set them |

A jail makes the start of a VM process 2.8 ms slower: the API socket exists 7.3 ms after the start
of `kiln jail`, compared with 4.5 ms for `kiln serve`. (Medians of 30 interleaved runs of a script
on an Intel Pentium J5040.) The whole cost occurs before the VM is created, so a program can start
jailed processes in advance.

## Background: the kernel mechanisms

**Namespaces.** A process normally shares the mounts, network interfaces and host name of the
system. With `unshare`, it receives its own instance of one of them. Containers are built from the
same mechanism.

**`pivot_root`** replaces the root directory of a mount namespace. Unlike after `chroot`, the old
root can then be unmounted, so that no path and no trick with an open directory leads back to it.

**Control groups** limit the resources of a set of processes, such as memory, CPU time or the number
of processes. They are directories in `/sys/fs/cgroup`, and their limits are files in these
directories.

**Capabilities** divide the privileges of root into about 40 individual ones. A process has several
sets of them. The *bounding set* limits what any program that the process executes can receive.

**`no_new_privs`** is a flag that a process cannot clear. The kernel then ignores `setuid` bits and
file capabilities at every `exec`.

## How it works

The caller starts `kiln jail` as root. The process jails itself and then executes Kiln again, as
`kiln serve`:

```mermaid
flowchart TB
    start["kiln jail, as root"] --> open["open the own program and read the device numbers"]
    open --> group["set the limits of the control group, then join it"]
    group --> namespaces["enter the network namespace,<br>and new mount, UTS and IPC namespaces"]
    namespaces --> root["make the directory the root, and unmount the old one"]
    root --> fill["create the device nodes and the writable directory,<br>and mount a read-only /proc"]
    fill --> files["mark inherited files as close-on-exec"]
    files --> limits["set the resource limits"]
    limits --> user["drop the capabilities, change the user, set no_new_privs"]
    user --> serve["execute the own program: kiln serve, unprivileged"]
```

**One process.** The process that the caller started is also the one that runs the VM. Its ID stays
the same, so a service manager can supervise it, and the caller can wait for it. A PID namespace
would prevent this, because only a child can be in a new one.

**`exec` as a clean cut.** Memory, threads and inherited files of the privileged phase do not
survive it. The new environment contains only what the caller passes: the variables for
[traces](../../docs/tracing.md). The program is executed through a file descriptor from outside the
jail. Therefore the jail contains no copy of it, and nothing in the jail has to be executable.

**Enter first, populate afterwards.** The directory can contain symbolic links that a previous VM
created. If root created `dev/kvm` from outside, a link named `dev` could redirect it to a directory
of the host. From inside the jail, every link ends in the jail.

**Device nodes of this boot and this user.** The directory can outlive its jail. The kernel assigns
the numbers of some devices at boot, such as that of `/dev/userfaultfd`, so an older node can refer
to another device. A node with another number or owner is therefore replaced. All other existing
files stay as they are.

**A `/proc` with one process.** Kiln reads its own page table, `/proc/self/pagemap`, to find the
guest memory that is in use. The jail therefore has a process file system. It is read-only, and its
mount options hide all other processes and all files that describe the host.

**PCI devices without the rest of `/sys`.** Kiln finds the VFIO nodes of a device through its links
in sysfs. A mount of sysfs would show the hardware of the host. The jail therefore has a read-only
file system in memory at `/sys`, with copies of these links for the devices of the VM only. The
nodes are in another one at `/dev/vfio`. The numbers of the nodes can change between boots of the
host, and a file system in memory never keeps an old one.

**Limits before the process.** The process joins the control group only after its limits are set,
and never runs without them.

## How it fails

`Jail::execute` returns only on failure. The process may then be partly jailed, so it prints the
error and exits. The VM does not exist yet at this point.

| Cause | Error code |
|---|---|
| The caller is not root | `KILN-E0801` |
| The root directory cannot be entered or populated | `KILN-E0802` |
| The control group cannot be created or limited | `KILN-E0803` |
| A namespace cannot be created or entered | `KILN-E0804` |
| Privileges cannot be dropped, or a resource limit cannot be set | `KILN-E0805` |

- **A device node is missing on the host,** for example `/dev/kvm`. The jail is created without it,
  and Kiln reports the missing device when a client creates a VM.
- **An outdated device node is in a read-only root.** The jail is not created (`KILN-E0802`). A node
  with the right number is accepted there, whatever its owner is.
- **A PCI device does not exist on the host.** The jail is not created (`KILN-E0426`). A device that
  is not bound to `vfio-pci` is no error of the jail. Kiln reports the driver when a client creates
  a VM.
- **Two VMs have the same user.** Each can then signal and trace the other. The crate cannot detect
  this, so `kiln jail --help` and the [jail guide](../../docs/jail.md) ask for a separate user for
  each VM.
- **The VM exits.** The directory and the control group remain. Only the caller knows when they are
  no longer needed.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Jail | `kiln jail`, in the same binary | a separate program, `jailer` | none; optional Landlock rules |
| Program in the jail | executed from outside, no file in the jail | a copy for each VM, 4.0 MB | |
| Execution of files in the jail | forbidden by the mount | allowed | |
| Network | empty, unless a namespace is given | that of the host, unless a namespace is given | |
| Own IPC and UTS namespaces | yes | no | |
| `/proc` in the jail | read-only, with only the VM process | none | |
| Own PID namespace | no | optional; the VM is then a child process | |
| Capability bounding set | emptied | unchanged | |
| Control groups | version 2 | versions 1 and 2 | |
| Control group limits | passed through | passed through | |
| Core dumps | disabled | unchanged | |

**A trade-off.** Firecracker copies its binary on purpose, so that two VM processes share no memory
pages. Shared pages can reveal through timing which code another process executes. Kiln shares its
program code between VMs, which reduces the memory per VM. The [threat
model](../../docs/threat-model.md) covers side channels.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Jail` with its settings |
| `execution.rs` | the order of the steps. `execution/absent.rs` replaces it on macOS |
| `control_group.rs` | the control group and its limits |
| `namespaces.rs` | the namespaces |
| `root_directory.rs` | the new root, the device nodes and the writable directory |
| `pci_devices.rs` | the nodes and the sysfs entries of PCI devices of the host |
| `inherited_files.rs` | close-on-exec for inherited files |
| `privileges.rs` | resource limits, capabilities, user and `no_new_privs` |
| `error.rs` | `JailError` and its error codes |

`crates/kiln-command-line/src/jail.rs` contains the command.

## Tests

```bash
cargo test -p kiln-jailer    # on Linux; regular files replace those of the control groups
cargo xtask test         # with real jails, as root on the lab host
```

`crates/kiln/tests/jail/main.rs` boots guests in jails and inspects the process from outside:

- its user, capabilities, namespaces, mounts and limits;
- its control group and its network;
- links in the root directory that point outside it;
- a console file that reaches the size limit, snapshots, and shared directories.

## Design decisions

- [0032](../../docs/decisions/0032-the-jailer.md): the self-jailing process and its order of steps
- [0163](../../docs/decisions/0163-proc-in-the-jail.md): the `/proc` of the jail
- [0081](../../docs/decisions/0081-jails-and-changed-memory-in-the-sdks.md): jails in the SDKs
