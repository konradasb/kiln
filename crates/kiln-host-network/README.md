# kiln-host-network

Per-VM host networking: a network namespace, a TAP device and NAT.

**Used by** `kiln-vmm` · **Linux only** · **`unsafe`** in one module, `namespace`

## The problem

A VMM connects a guest to a *TAP device*, a virtual network interface on the host. The VMM does not
usually create the rest of the network: an address, a route, address translation, a name server, and
the removal of all these when the VM ends. Users of other VMMs write scripts for this, and the
scripts have to handle a VMM process that was killed.

Cloning makes the problem harder. All clones of a guest have the same IP address, so they cannot
share a network.

With Kiln, the option `--net` is enough:

```bash
sudo kiln run -f vm.toml --net
```

The guest starts 17 ms later than with an existing TAP device (222 ms and 239 ms, medians of 25 runs
on an Intel Pentium J5040). Kiln needs 4 ms of this, and the guest kernel the rest.

## Background: how Linux builds a network

- **A network namespace** is a separate instance of the network stack, with its own interfaces,
  addresses, routes and packet rules. Two namespaces can use the same addresses without a conflict.
- **A veth pair** is a virtual cable. Its two interfaces can be in different namespaces.
- **NAT** (network address translation) replaces addresses in packets. *Masquerading* gives outgoing
  packets the address of the host, so that replies return to the host.
- **nftables** is the packet filter of Linux, which also performs NAT.
- **Netlink** is the protocol for changing all of this. The programs `ip` and `nft` use it.

## How it works

Each VM has its own namespace, and all namespaces look the same from the inside:

```mermaid
flowchart LR
    subgraph guest["Guest"]
        eth0["eth0<br>198.18.0.2"]
    end
    subgraph namespace["Network namespace of the VM"]
        tap["tap0<br>198.18.0.1"]
        uplink["uplink<br>198.18.0.17"]
    end
    subgraph host["Host"]
        veth["kiln0<br>198.18.0.16"]
        nic["network interface"]
    end
    eth0 --- tap
    tap -->|NAT| uplink
    uplink --- veth
    veth -->|NAT| nic
```

- **The guest always has the address 198.18.0.2.** A clone or a restored VM keeps its address, and
  open connections within the guest are not affected.
- **The address on the host is unique.** The search begins at an address that is derived from the
  index of the interface `kiln0`, and skips addresses in use. The route to the new address reserves
  it, because Linux refuses a second route to a network, but accepts an address twice. The range
  198.18.0.0/15 is reserved for network benchmarks, and has addresses for 65,535 guests.
- **The gateway has the same MAC address in every namespace.** A guest caches this address. A clone
  can therefore send packets immediately, without an ARP request.
- **The gateway is the name server.** The namespace forwards DNS queries to the first name server of
  the host that is not on the loopback interface.

- **The ARP entries of the veth pair are permanent.** Kiln specifies both MAC addresses. Linux limits
  the number of dynamic entries of a host, but not that of permanent ones.

**Isolation.** Only the host can open connections to a guest. Other VMs and other hosts cannot. The
namespace drops packets with a forged source address, and packets to other VMs. It also limits the
number of connections that Linux has to track for a guest to an eighth of the table of the host.

**Cost for the host.** Linux evaluates the filters of a namespace only for the packets in it. The
host has no filter of Kiln, so its cost for a packet does not depend on the number of VMs. It has
one rule for address translation per VM, which Linux evaluates for the first packet of each
connection. The administrator can replace these rules with [one for all
VMs](../../docs/operations.md#more-than-1000-networks).

**Cleanup.** Kiln removes nothing itself. Each part of the network depends on an open file
descriptor, and the kernel closes these when the process ends, even after `kill -9`:

| Part | Removed with |
|---|---|
| namespace and TAP device | the file descriptor of the TAP device |
| veth pair | the namespace |
| rules on the host | the netlink socket that created them |

The last row is the reason why Kiln speaks netlink itself. Rules can be owned by a process, and
rules created with the program `nft` would disappear when `nft` exits.

## How it fails

- **Missing privileges.** Creating a network requires `CAP_NET_ADMIN` and `CAP_SYS_ADMIN`. A user
  without them can use an existing TAP device, or [`kiln-user-network`](../kiln-user-network).
- **Packet forwarding is disabled on the host.** The guest then reaches only the host. Kiln logs the
  `sysctl` command that enables forwarding, and does not change the setting itself.
- **No usable name server on the host.** Kiln logs a warning. The network works without DNS.
- **A firewall on the host drops forwarded packets.** It also drops those of the guest. The rules of
  Kiln cannot override other rules.
- **All addresses are in use.** The creation fails with `cannot reserve addresses for the veth
  pair`.
- **The host has about 1,000 networks of Kiln.** Linux accepts at most 1,024 chains of packet rules
  for each hook, and each network needs one. The creation of another network fails, unless the
  administrator has created the rule for all VMs.
- **The guest has too many connections.** The first packet of each further connection is dropped.
- **Any other error** names the step that failed, such as `cannot create a veth pair`. The kernel
  removes the parts that already exist.

**Limitations.** Only IPv4 is supported. By default, a guest can reach everything that the host can
reach. [`kiln-packet-filter`](../kiln-packet-filter) restricts this.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| TAP device | created, or existing | existing | created, or existing |
| Address of the TAP device | assigned | by the user | optional |
| Routes, NAT and DNS | configured | by the user | by the user |
| Networks for clones | separate namespaces | by the user, documented | by the user |

The documentation of Firecracker describes a similar design for clones as an example, with one
namespace per VM and address translation. Users set it up with `ip` and `iptables`.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `HostNetwork`, which creates the network, and its errors |
| `address_pairs.rs` | the choice of unused addresses |
| `creation.rs` | the creation of a network, step by step |
| `creation/links.rs` | interfaces, addresses and routes |
| `creation/packet_rules.rs`, `host_rules.rs` | the nftables rules |
| `creation/packet_rules/steps.rs` | the expressions of a rule |
| `flow_limit.rs` | the limit of connections |
| `creation/netlink.rs` | the netlink protocol |
| `name_servers.rs` | the choice of the name server |
| `creation/namespace.rs` | the system call that creates a namespace |

## Tests

```bash
cargo test -p kiln-host-network        # on Linux
cargo xtask test                   # with real networks
```

- The unit tests cover the message format, the choice of addresses, and the choice of the name
  server.
- `crates/kiln-vmm/tests/linux_guests/automatic_network.rs` starts VMs with a network. The tests
  check that a guest reaches other hosts and the name server, that only the host reaches the guest,
  and that nothing remains after the VM ends.
- `host_networks.rs` in the same directory writes packets to the TAP device without a VM. The tests
  cover forged packets, the limit of connections, and many networks.
- `forked_networks.rs` in the same directory tests the networks of clones.

## Design decisions

- [0038](../../docs/decisions/0038-a-network-for-each-vm.md): the design and its measurements
- [0299](../../docs/decisions/0299-networks-for-thousands-of-vms.md): the place of the rules, and the
  alternatives
- [0300](../../docs/decisions/0300-limit-of-connections-per-guest.md): the limit of connections
- [0105](../../docs/decisions/0105-udev-rule-for-kiln-interfaces.md): one queue per interface, and a
  udev rule for faster clones
