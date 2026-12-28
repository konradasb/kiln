# 0037: Per-thread path access

**Context.** The seccomp filters of [decision 0020](0020-system-calls-of-each-thread.md) prevent
every thread from opening files, but a filter cannot see which path a system call refers to. The
control thread removes the VM's sockets at exit, and could have removed any file belonging to its
user. A worker connects to the `host_ports` sockets, and could have reached any abstract socket on
the host, such as that of a session bus.

**Choice.**

- **Landlock on every thread, always.** `kiln-seccomp` became `kiln-confinement`, which contains
  both layers of confinement, so that no thread can have one without the other. Cloud Hypervisor
  offers Landlock as an option, with rules that the user has to write.
- **Nothing is allowed.** Kiln opens what a VM needs before the guest runs, and Landlock does not
  affect files that are already open. There are therefore no rules to write or to forget. The one
  exception: the control thread may remove files from the directories that hold the VM's own
  sockets, and may remove the directory that Kiln made for the VM.
- **TCP and abstract sockets too.** Landlock has rules for both, and Kiln allows neither. Threads
  that connect to the host for a device can still use pathname sockets, such as the worker of a
  vsock device with `host_ports`. Without a jail, these include all sockets that the user of the
  process can access. The filters of all other threads allow no connection.
- **No signal restrictions.** Each thread is confined separately, so Landlock could prevent the
  control thread from interrupting the vCPUs. The seccomp filters allow no system call that can
  send a signal to another process ([0212](0212-signals-from-timers.md)).
- **A host without Landlock still runs VMs**, behind the seccomp filters, except VMs with a shared
  directory that do not run as root. Nothing else would confine their file servers. `kiln doctor`
  reports this and what to change. Linux 6.12 supports everything Kiln uses, and an older kernel
  enforces the part that it supports.
- **The `landlock` crate**, written by the Landlock maintainers. It adds one other small crate and
  spares Kiln three system calls in `unsafe` code.

**Known limits.** A rule applies to a directory and everything in it. If the API socket is in a
directory with other files, the control thread can remove those files as well. Background VMs have
their own directory.

**Later.** Taking a snapshot, or hot-adding a disk to a running VM, needs a file whose path could
not be known in advance. Another process has to open the file and hand it over.
