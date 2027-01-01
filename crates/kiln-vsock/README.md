# kiln-vsock

virtio-vsock device, with Unix sockets on the host.

**Runs in** the VM process, on a worker thread · **No `unsafe`**

## The problem

A host program often has to talk to a program in the guest, for example to run a command. A network
connection is a poor fit: the guest needs an address, a route and a firewall rule, and the host has
to wait until the network is up.

vsock is a direct channel without a network. The [guest agent](../kiln-agent) uses it, and therefore
also `kiln exec` and `kiln cp`. A program in a restored guest answered on vsock 8.46 ms after the
start of the restore, compared with 17.12 ms for Firecracker and 21.31 ms for Cloud Hypervisor.
(Medians of 30 runs with a guest of 512 MiB, on an Intel Pentium J5040.)

## Background: vsock

`AF_VSOCK` is a socket family of Linux for communication between a VM and its host. Programs use it
like TCP: one side listens on a port, and the other side connects. The address is a number, the
*context ID* (CID). The host always has CID 2, and a guest has a CID of 3 or higher.

The guest kernel contains a virtio-vsock driver. The driver exchanges packets with the VMM through
three queues: one per direction, and one for events. The host kernel has an implementation of the
other side (`vhost-vsock`). It requires access to `/dev/vhost-vsock`, and each CID must be unique on
the host.

Kiln implements the device itself, and translates each connection to a Unix socket. This requires no
kernel module and no privileges, access is controlled by file permissions, and many guests can have
the same CID.

## How it works

```mermaid
flowchart LR
    subgraph host
        client["host program"] -->|"connect 1024"| socket["vsock.sock"]
        server["host program<br>listens on agent.sock"]
    end
    subgraph vm["VM process"]
        device["kiln-vsock"]
    end
    subgraph guest
        gserver["listens on<br>port 1024"]
        gclient["connects to<br>host port 5000"]
    end
    socket --> device --> gserver
    gclient --> device -->|"host_ports: 5000"| server
```

**From the host to the guest.** The device has a single Unix socket for all guest ports. A program
connects, and sends the port as a line of text:

```text
host program              Kiln                        guest
     │  connect 1024\n      │                           │
     ├─────────────────────►│   request, port 1024      │
     │                      ├──────────────────────────►│
     │                      │   response                │
     │  connected\n         │◄──────────────────────────┤
     │◄─────────────────────┤                           │
     │  data                │   data                    │
     │◄────────────────────►│◄─────────────────────────►│
```

If the connection fails, the reply contains the reason, for example `refused port-closed`. If the
guest is still booting, the reply is delayed until its driver is active. The program therefore does
not have to retry until the VM has booted.

A connection can also arrive through the API. The server hands the socket over to the device, which
treats it like one that it has accepted itself. This makes programs in the guest reachable from
another host, through `kiln expose`.

**From the guest to the host.** The guest can connect only to the ports in `host_ports`. Each of
them is mapped to the Unix socket of a host program. All other ports are closed, and Kiln never
derives a path from a port number of the guest.

**The exit code of a guest.** 256 closed ports have a meaning: port `0x6b690000` plus *N* reports the
exit code *N*. The init process of a [guest from a container
image](../../docs/decisions/0200-oci-images.md) attempts such a connection before it powers the guest
off. The device records the number, and refuses the connection as for all closed ports. The report
needs no host program, no buffer and no other device.

**Flow control.** Both sides announce in each packet how much data they can accept (*credit*). This
determines how Kiln handles data:

- *Host to guest:* Kiln reads from the Unix socket only when the guest has credit, and directly into
  guest memory. No buffer is necessary.
- *Guest to host:* Kiln writes directly from guest memory to the Unix socket. If the host program is
  slow and the socket is full, Kiln buffers up to 64 KiB. The guest receives new credit when the
  buffer empties.

**Fairness.** The connections take turns, with one packet per turn. A large transfer therefore does
not block other connections. After 64 packets, the thread continues with other devices.

**Pause.** The connections survive a pause of the VM, because the Unix sockets remain open.

**Restore and fork.** A restored guest still has its old connections, but their Unix sockets do not
exist in the new process. Kiln sends an event of the virtio specification, the *transport reset*.
The driver then closes all connections and reads its CID again, so a clone can have a new CID.
Programs that listen in the guest continue to listen.

The driver also closes connections that are created before it processes the event. Kiln therefore
accepts host programs and processes packets of the guest only afterwards. It detects this when the
driver provides the next event buffer.

## How it fails

- **No program in the guest listens on the port:** the host program receives `refused port-closed`.
- **A host program does not read:** the guest runs out of credit, and its program waits. Other
  connections are not affected.
- **The guest ignores the credit:** Kiln resets this connection.
- **The guest opens many connections:** the limit is 1024 connections, including those of host
  programs. The buffers therefore occupy at most 64 MiB. With a low limit of open files, Kiln
  refuses connections earlier, so that 512 file descriptors remain for the rest of the process.
- **Many host programs connect, and send no request:** at the limit, a new connection replaces the
  oldest of them, which receives `refused too-many-connections`.
- **A host program closes its socket before the guest has answered:** Kiln ends the connection. The
  repeated health checks of a guest that hangs therefore do not use up the connections.
- **The process has no free file descriptor for a host program:** the program waits. The device
  tries again after 100 ms.
- **The guest sends many invalid packets, and does not read the replies:** Kiln queues up to 256
  replies. After that, it stops processing packets of the guest until the guest reads.
- **The driver violates the virtio protocol:** the device stops until the driver resets it. The VM
  continues to run.
- **A host program closes its socket while the guest is still sending:** the guest receives all data
  that the program sent before. Kiln discards the data of the guest.
- **The guest closes a connection while the host program is still reading:** the program receives
  all data that the guest sent before.

## Compared with Firecracker and Cloud Hypervisor

All three implement the device in the VMM, with Unix sockets on the host.

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Request of a host program | `connect 1024` | `CONNECT 1024` | `CONNECT 1024` |
| Reply | `connected`, or `refused` with a reason | `OK` with a port, or the connection closes | `OK` with a port, or the connection closes |
| Host sockets for the guest | only the paths in the settings | `PATH_PORT` for any port | `PATH_PORT` for any port |
| Connections | 1024 | 1023 | 1023 |
| Buffer per connection | 64 KiB | 64 KiB | 64 KiB |
| Connections from another host | through the API | no | no |
| New CID for a restored guest | yes | no | no |
| `SOCK_SEQPACKET` | no | no | yes |

The protocol of Kiln is intentionally not compatible with the other two; see decision 0016.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the device and its settings |
| `socket.rs` | the Unix socket for host programs |
| `arrivals.rs` | the queue of connections from the API |
| `greeting.rs` | the request line and the reply |
| `task.rs` | the task that serves the queues, and the reset event |
| `connections.rs` | the set of connections, their ports and their turns |
| `connection.rs` | one connection: states, credit and buffer |
| `packet.rs` | the packet format |
| `activity.rs` | the counters for the metrics |
| `exit_report.rs` | the exit code that a guest reports |

[`kiln-virtio`](../kiln-virtio) contains the queues, and [`kiln-event-loop`](../kiln-event-loop)
contains the worker thread. The user documentation is [docs/vsock.md](../../docs/vsock.md).

## Tests

```bash
cargo test -p kiln-vsock
cargo xtask fuzz vsock
```

- The tests use a simulated driver, which can violate the protocol. A property test sends arbitrary
  packets, and then checks that a new connection still works.
- `tests/open_file_limit.rs` checks that a device without free descriptors accepts a host program
  later.
- The fuzz target `vsock` sends arbitrary packets.
- The integration tests of `kiln-vmm` and `kiln` use vsock with Linux guests, including after a
  restore and in forks.

## Decisions

- [0016](../../docs/decisions/0016-vsock-on-unix-sockets.md): the protocol for host programs, and
  Unix sockets
- [0118](../../docs/decisions/0118-vsock-over-the-api.md): connections over the API
- [0263](../../docs/decisions/0263-file-descriptors-for-guests.md): the file descriptors that a
  guest can occupy
