# 0067: Creation of a child's resources

**Context.** A VM is forked by forking its process
([0058](0058-a-forked-vm-is-a-forked-process.md)). That process cannot open anything
([0037](0037-what-threads-may-do-with-paths.md)), and neither can its child processes. However, each
child needs an API socket, a log, a network and overlays, and users want to type `kiln fork web` and
nothing more.

**Choice.**

- **The client creates everything and sends the open files**, as for a snapshot
  ([0050](0050-who-opens-the-files-of-a-snapshot.md)). The request lists the children and the
  resources of each. A child count alone would not be enough, because somebody has to create their
  files.
- **A child serves its API on a socket that is listening before the child exists.** A client can
  connect immediately and receives its response when the VM is ready. If the child fails, the
  connection closes and the child's log gives the reason. No polling is needed.
- **The response contains a process or an error for each child.** The host may refuse to create the
  tenth process. The other nine exist, and killing them would gain nothing.
- **A child gets standard streams and a session of its own.** Its standard input is its lock in the
  runtime directory, as for any background VM. Otherwise it would hold its parent's lock, and Ctrl-C
  on the parent's terminal would kill it.
- **The process that flushes the disks closes standard input and output**
  ([0064](0064-a-fork-does-not-wait-for-the-storage.md)). It may keep writing for seconds after the
  VM has exited, and `kiln rm` would wait for it.
- **The command derives the contents of `vm.json` and does not take them from any process.** `kiln
  start` opens the files named there with the user's rights. Every other VM writes `vm.json` before
  its guest runs, but a parent's process has been running a guest for some time. If the guest had
  taken over that process, it could name any of the user's files as a disk. The command therefore
  takes the earlier spec and changes only what it has created itself. From the process it takes only
  the CID and whether a new overlay is in use.
- **An overlay is named after the original, with a number appended**, as in `web.overlay.3`. The
  overlays sit side by side, and the name of an overlay's overlay grows no longer.
- **If the children do not fit in one request, they are created by several requests**, and the VM
  stays paused throughout. All of them therefore resume from the same instant. Linux allows 253
  files per message, which is enough for 22 to 63 children.
- **The kernel automatically reaps the children of a forkable VM** when they exit. Otherwise
  something would have to wait for each one, and the control thread must not.

**Rejected.**

- *A helper process that opens files for the VM.* It would have to decide what a VM is allowed to
  have, and it would have to live as long as the VM.
- *Creating children by restoring an in-memory snapshot.* Each child needs a new process, and the
  memory would have to be in a file shared by all of them, which makes the parent slower.
- *Refusing `kiln fork` for a VM attached to a terminal.* Its children run in the background, and
  nothing else is different.

**Measured** on an Intel Pentium J5040 server, with a debug build and five runs each: `kiln fork`
takes 23 ms for one child and 91 ms for ten. With a network for each child, it takes 30 ms and 247
ms, because the networks are created one after another. [Decision
0105](0105-udev-rule-for-kiln-interfaces.md) has newer numbers, and shows that most of this time is
the host's reaction to new interfaces.

**Known limits.**

- Files cannot be sent over TCP (`kiln expose`), so a VM cannot be forked from another host.
- `kiln fork` looks for VMs in the runtime directory. A jailed VM is forked through its API, and its
  children are in the same jail.
- Nothing records which VM is a child's parent.
