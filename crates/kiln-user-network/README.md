# kiln-user-network

Userspace networking without host privileges.

**Used by** `kiln-vmm`, `kiln-command-line` · **Linux and macOS** · **No `unsafe`**

## The problem

A virtual network device needs a counterpart on the host. The usual one is a TAP device, and only
root can create it. A developer without root privileges can therefore start VMs, but cannot connect
them to a network.

[passt](https://passt.top) solves this problem without privileges. Kiln starts it with the option
`--net backend=user`:

```bash
kiln run -f vm.toml --net backend=user,ports=8080:80
```

On macOS, [gvproxy](https://github.com/containers/gvisor-tap-vsock) takes the place of passt. The
command and the addresses are the same, and [gvproxy on macOS](#gvproxy-on-macos) has the
differences.

The price is throughput: 5.6 Gbit/s to the guest, compared with 12.2 Gbit/s over a TAP device (Intel
Pentium J5040, passt of December 2026, median of 20 transfers; TAP device: 3 transfers).

## Background: a network without a network interface

Any program may open ordinary TCP and UDP sockets. passt uses only these. It receives the Ethernet
frames of the guest, and handles the TCP connections in them itself. For each connection, passt
opens a socket on the host, and copies the data between the two. To other hosts, the traffic looks
like that of a normal program.

## How it works

```mermaid
flowchart LR
    guest["Guest"] -->|Ethernet frames| kiln["Kiln"]
    kiln -->|socket pair| passt["passt"]
    passt -->|"TCP and UDP sockets"| network["Network of the host"]
```

- **One passt process per network device.** Kiln creates a pair of connected sockets, and passes one
  of them to passt.
- **Large socket buffers.** passt drops frames that the socket has no room for, including
  acknowledgements. Kiln therefore requests 4 MiB for each direction. With the passt of Debian 13,
  downloads rise from 1.9 to 4.5 Gbit/s ([decision
  0149](../../docs/decisions/0149-socket-buffers-for-passt.md)).
- **No process management.** passt exits when the socket of Kiln is closed. The kernel closes it
  when the VM ends for any reason, including `kill -9`.
- **A passt process that already runs** can take the place of the new one, with the field `socket`
  of the network card. A jailed VM process needs this, because its root directory contains no
  programs. passt then runs outside the jail, with the options and ports that the operator chooses.
- **The guest uses the same addresses as in an automatic network,** which
  [`kiln-host-network`](../kiln-host-network) creates. The guest needs no other configuration.
- **Published ports** (`ports=8080:80`) are open only on 127.0.0.1 by default.
- **The guest cannot reach the loopback interface of the host.** By default, passt would allow this,
  and local databases often accept connections from there without a password.

## gvproxy on macOS

gvproxy works like passt, but trusts the guest more. Kiln compensates for the differences ([decision
0264](../../docs/decisions/0264-userspace-networking-on-macos.md)):

| | passt | gvproxy |
|---|---|---|
| Connection to Kiln | an inherited socket | a socket as standard input and output |
| Length of a frame | big-endian `u32` | little-endian `u16` |
| Loopback interface of the host | out of reach with `--no-map-gw` | out of reach with a translation table to an address without a route |
| Control interface | none | open to the guest, so Kiln protects it with a random token |
| Confinement | its own namespaces and system call filter | a sandbox profile of Kiln |
| Report of a successful start | the parent process exits | none, so Kiln waits for the answer to an ARP request |
| Report of an error | exit code and messages | messages only, which Kiln reads from a second attempt |

The configuration and the token are files in a temporary directory that only the user can read. Kiln
removes them when gvproxy has started.

A guest sends 11.0 Gbit/s to its host and receives 14.2 Gbit/s (Apple M4, gvproxy 0.9.1, 1 TCP
connection, median of 10 transfers).

## How it fails

- **passt or gvproxy is not installed:** an error states this. `kiln doctor` checks for it too.
- **A port is in use:** Kiln tries again for 500 ms, because the passt process of a stopped VM
  closes its ports with a short delay. After that, the error contains the message of passt.
- **passt or gvproxy hangs at its start:** the VM is not created, and the error comes after 10 s.
- **No program listens on `socket`,** or the VM process may not write to it: the VM is not created.
- **passt crashes:** the guest has no network until the VM is restarted.
- **passt is older than May 2026:** uploads stall for about 0.6 s, and `kiln doctor` reports it.
- **gvproxy is older than 0.9.0:** the VM is not created, because this version has no token.

**Limitations.** passt must be a version of February 2024 or later. Only IPv4 is supported. Decision
0149 describes the stalls that remain with the newest version.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 have no integrated userspace networking. Both require a
TAP device by default. Cloud Hypervisor also supports network devices in separate processes, with
the vhost-user protocol.

## Code map

| File | Contents |
|---|---|
| `src/lib.rs` | `start_user_network` starts a network, and tries again if a port is in use |
| `src/linux.rs` | passt: its command line, its messages and its versions |
| `src/macos.rs` | gvproxy: its command, its readiness and its messages |
| `src/macos/settings.rs`, `src/macos/profile.sb` | the configuration and the sandbox profile of gvproxy |
| `src/connection.rs` | `connect_to_passt` and `use_connection` attach to a running program, on Linux only |
| `src/installation.rs` | the search for the program |
| `src/send_buffer.rs` | the size of the socket buffers |

The transfer of frames is in [`kiln-net`](../kiln-net).

## Tests

```bash
cargo test -p kiln-user-network        # the part of this system
cargo xtask test                   # with passt
```

The unit tests check the command line, the versions, the socket size and the error messages.
`crates/kiln-vmm/tests/linux_guests/userspace_network.rs` runs Linux guests with passt.
`crates/kiln/tests/jail/main.rs` contains the test with a jail. The tests include DNS, published ports,
restores, forks, and a passt process that is killed.
`crates/kiln/tests/run_on_macos/networks.rs` runs Linux guests with gvproxy on a Mac.

## Design decisions

- [0092](../../docs/decisions/0092-userspace-networking.md): the choice of passt, measurements, and
  limits
- [0144](../../docs/decisions/0144-connection-to-a-running-passt.md): the connection to a running
  passt
- [0149](../../docs/decisions/0149-socket-buffers-for-passt.md): the size of the socket buffers
- [0264](../../docs/decisions/0264-userspace-networking-on-macos.md): gvproxy on macOS
