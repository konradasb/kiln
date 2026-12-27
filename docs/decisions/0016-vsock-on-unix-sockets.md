# 0016: Vsock over Unix sockets

**Context.** Host programs must reach the guest without a network, and the guest must reach some
host programs. Firecracker and Cloud Hypervisor share a convention: a host program writes `CONNECT
<port>`, reads `OK <port>`, and learns nothing if the port is closed. A guest connection goes to the
socket at `<path>_<port>`, whatever is listening there. Decision 0013 prevents Kiln from copying
this convention.

**Choice.**

- A host program connects to a single socket and sends `connect <port>` on a line. The reply is
  `connected`, or `refused` with a reason: `port-closed`, `invalid-request` or
  `too-many-connections`. The program may send data immediately after its request line.
- Until the guest driver is up, the program's request waits, so the program does not need to retry.
  Once the driver is up, a port with no listener is closed, and the program must retry.
- The guest can reach only the host ports listed in the settings, each with a socket path. It cannot
  probe for others.
- Connections survive a pause. A device detects whether a session belongs to a new driver or is a
  continuation. If the session continues in a process that does not hold the connections, the guest
  has been restored from a snapshot and is told that the connections are gone.
- Data sent by the guest goes directly to the host socket. If the host program is slow, up to 64 KiB
  per connection is buffered. Data sent on a connection that the guest has closed is still
  delivered, even after Linux stops waiting for the close. The limit is 1024 connections, so a guest
  can consume at most 64 MiB of buffer memory.
- Only stream sockets are supported for now.

**Open.** The buffer size is a guess until throughput is measured.
