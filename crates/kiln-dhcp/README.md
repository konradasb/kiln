# kiln-dhcp

DHCP server for a single guest, without state.

**Used by** `kiln-net`, `kiln-vmm` · **No `unsafe`**

## The problem

A guest on a network that Kiln creates always has the same address, 198.18.0.2. The kernel argument
`ip=` can configure it, but only if the kernel contains the driver of the network card. The kernels
of distributions load the driver from an initramfs. Rocky Linux 9, Alpine Linux 3.25 and Amazon
Linux 2023 then ignored the argument and asked for an address by DHCP. They had no network, because
no server answered.

This crate answers. It consists of about 380 lines without the tests, including comments.

## Background: DHCP

A machine without an address sends a UDP datagram to all machines on its network, and a server
responds with an address. The exchange has four messages:

```mermaid
sequenceDiagram
    participant guest as Guest
    participant server as kiln-dhcp
    guest->>server: discover
    server->>guest: offer: 198.18.0.2
    guest->>server: request: 198.18.0.2
    server->>guest: acknowledgment
```

A normal server manages a pool of addresses. It stores which client has which address and until
when.

## How it works

- **The server has no state.** There is one guest and one address, so each response follows from the
  request alone. A restored VM and each child of a fork need no preparation.
- **`kiln-net` passes the requests to the server.** It inspects only frames to all machines, and
  reads only the receiver address of all other frames. Requests do not reach the network of the
  host, so the [egress rules](../kiln-packet-filter/README.md) do not apply to them.
- **The lease does not expire.** The guest never renews it.
- **The response contains** the address, the subnet mask, the gateway and the name server.
- **Only one card of a VM has a lease,** the first one with an automatic network. All automatic
  networks have the same addresses. With a lease for each card, the guest would have two default
  routes.

On a [userspace network](../kiln-user-network/README.md), `passt` answers the requests.

## How it fails

- **The request is invalid.** There is no response. The guest is untrusted, so all sizes are
  checked.
- **The guest asks for another address,** for example one from an earlier network. The server
  refuses it, and the client then starts again with a new exchange.
- **The guest loses a response,** for example because its receive queue is full. Clients repeat
  their requests.

## Compared with Firecracker and Cloud Hypervisor

Neither Firecracker 1.19.0 nor Cloud Hypervisor 55.0 has a DHCP server. Users run one on the host,
such as `dnsmasq`, or configure the address in the guest.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `Lease`, and the choice of the response |
| `message.rs` | the DHCP format |
| `frame.rs` | the parser for requests, and the frame of a response |

## Tests

```bash
cargo test -p kiln-dhcp
```

- The unit tests check each kind of request, and a property test passes changed frames.
- The fuzz target `dhcp` does the same with generated inputs.
- `crates/kiln-vmm/tests/linux_guests/automatic_network.rs` runs a DHCP client in a Linux guest.

## Design decisions

- [0186](../../docs/decisions/0186-dhcp-for-automatic-networks.md): the place of the server, and its
  scope
