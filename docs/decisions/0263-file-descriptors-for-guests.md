# 0263: File descriptors for guests

**Context.** A guest causes open files in the process of its VM: up to 1,024 vsock connections
([0016](0016-vsock-on-unix-sockets.md)), and up to 64 files for each shared directory
([0148](0148-direct-access-to-shared-files.md)). The same process needs descriptors for clients of
the API, snapshots, hotplug and forks. Its limit of open files is often sufficient for both, but not
with `kiln jail --open-files 1024` or with a low hard limit of the user.

**Choice.** A guest can occupy only descriptors below a bound, which is the limit of open files
minus 512. If the limit is below 1,024, the bound is half of it.

- **The number of the descriptor decides.** The kernel always assigns the lowest free descriptor. A
  device closes a new file for the guest whose descriptor is not below the bound, so all higher
  ones remain for the process. The rule needs no count, and covers all devices together.
- **A vsock connection beyond the bound is refused,** like one beyond the limit of 1,024. This
  includes connections of host programs.
- **A shared file beyond the bound stays with the file server,** which transfers its content more
  slowly.
- **The process reads its limit before the confinement.** The seccomp filters do not permit the
  system call, and forks and hotplug create devices later.

The default limit of a jail, 2,048, still permits 1,024 connections.

**Rejected.**

- *A lower number of connections for each device.* The number of shared directories can change while
  the VM runs, so the share of each device would have to change too.
- *A counter for all devices.* Each device would have to return its share after every close, a pause
  and a fork.
- *An error for a low limit at the start.* Most VMs need fewer than 100 descriptors.
