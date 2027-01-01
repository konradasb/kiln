# 0289: End of the helper processes of a VM

**Context.** A forkable VM and a VM with hotplug have a ring server
([0214](0214-rings-from-another-process.md)). A VM with hotplug also has a starter of file servers
([0237](0237-hotplug-of-shared-directories.md)). Both serve all forks of the VM, and ended when all
connections were closed.

A connection ends when no process has its far end open. This includes the files in unread messages
and in pending requests. The end of these processes therefore depended on how each VM uses its open
files.

**Choice.** Each of the two processes also ends with a file that the kernel controls.

- **The ring server uses its seccomp listener.** All forks of a VM inherit the filter of its control
  thread. The kernel reports `POLLHUP` on the listener when no thread has the filter any more. The
  VMs can neither release the filter earlier nor replace the listener.
- **The starter of a forkable VM uses a pidfd of the ring server.** The VM process creates it before
  the guest runs. Without forks, a pidfd of the VM process itself is sufficient
  ([0293](0293-end-of-file-servers.md)).
- **The ring server also receives the listener on a host that forbids `io_uring`.** The VM processes
  then request no rings, but the server still needs to know when they have ended.

Closed connections still end both processes. This is usually the first event.

**Rejected.**

- **A check of each passed socket.** The server could refuse a socket whose peer it already has. It
  cannot know which files another helper process has open.
- **A pidfd of each VM.** The connection of a child is created before its process. The server would
  have to trust the parent with the process ID.
- **The listener in the starter too.** The kernel refuses a trapped system call as soon as nobody has
  the listener. With a second owner, a control thread would wait forever if the ring server ended
  during its call.

**Limits.**

- A process can have only one filter with a listener. In a container that already has one, both
  processes rely on the connections.
- If the ring server of a forkable VM fails, the starter ends too, and no directory can be added to
  the VMs any more.
- macOS has no listener, so the starter relies on the connections.
