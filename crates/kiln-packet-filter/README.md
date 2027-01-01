# kiln-packet-filter

Egress allowlist for guest network frames.

**Used by** `kiln-net`, `kiln-spec`, `kiln-vmm` · **Any operating system** · **No `unsafe`**

## The problem

A VM often runs code that its operator does not trust: a customer's program, or the output of a
language model. On a network that Kiln creates, this code can reach everything that the host can
reach. That includes the internet, but also the operator's databases and the metadata service of the
cloud provider.

The usual solution is a set of firewall rules on the host. They require root privileges to create
and to change, which the VMM process should not have. Kiln already processes every frame of the
guest, and can check it at that point:

```toml
[[networks]]
backend = "automatic"
reach = ["github.com", "tcp:10.0.0.5:5432"]
```

The check costs little. A guest sent 12.99 Gbit/s to the host with three rules, and 13.15 Gbit/s
without (medians of 12 alternating measurements with a script, Intel Pentium J5040). The difference
is within the measurement error.

## Background: what a frame reveals

A guest sends Ethernet frames through a virtio-net device. The start of a frame contains all the
information that a simple firewall uses:

```text
┌────────────┬──────────┬──────────────────┬────────────────────┐
│ virtio-net │ Ethernet │ IPv4             │ TCP, UDP or ICMP   │
│ 12 bytes   │ 14 bytes │ 20 bytes         │ 14 bytes examined  │
├────────────┼──────────┼──────────────────┼────────────────────┤
│ checksum   │ type     │ protocol,        │ destination port,  │
│ request    │          │ destination      │ TCP flags          │
└────────────┴──────────┴──────────────────┴────────────────────┘
```

**Connections.** A TCP connection starts with a segment that has the SYN flag and no ACK flag. All
later segments have the ACK flag. A firewall can therefore distinguish a new connection from a reply
without storing any state.

**Domain names.** A packet contains only addresses. To connect to `github.com`, the guest first asks
a name server for the addresses of this name with DNS, usually in one UDP datagram. The response
contains the addresses, each with the time for which it is valid (TTL). A firewall that knows names
must therefore read these messages.

**Checksum offload.** A guest can leave the checksum of a packet to the host. It then specifies the
position at which the host writes the checksum.

## How it works

`kiln-net` copies the first 60 bytes of each outgoing frame and asks the filter:

1. **ARP** is always permitted. It does not leave the network of the VM.
2. **TCP segments of connections from the host, and ping replies to it,** are always permitted, so
   `reach = []` still allows the host to connect to the guest. A UDP datagram needs a rule, because
   the filter cannot distinguish a reply from a request.
3. **All other IPv4 packets** need a rule that permits their destination.
4. **Everything else** is dropped, for example IPv6 and VLAN tags.

| Rule | Permits |
|---|---|
| `everything` | all destinations, without a check |
| `internet` | public addresses, and the name server that Kiln provides |
| `dns` | only this name server |
| `github.com`, `*.github.com`, `tcp:github.com:443` | the public addresses of a name, or of all names below it |
| `10.0.0.0/8`, `10.0.0.5:443`, `tcp:10.0.0.5:8000-8080` | an address range, optionally with ports and a protocol |

- **Rules only permit.** Their order does not matter. `internet` covers the most common reason for a
  deny rule, because it excludes all private networks.
- **The filter tracks no connections.** It examines what the guest sends. The rules of the VM's
  network namespace already restrict what reaches the guest
  ([`kiln-host-network`](../kiln-host-network)).
- **Rules can change while the VM runs,** with `kiln update` or the API. New rules apply to existing
  connections too.

**Rules with names** make the filter read the DNS messages between the guest and the name server
that Kiln provides:

```text
 guest                         filter                          name server
   │  address of github.com?     │                                  │
   ├────────────────────────────►│  a rule permits the name         │
   │                             ├─────────────────────────────────►│
   │                             │  140.82.121.4, TTL 60 s          │
   │  140.82.121.4               │◄─────────────────────────────────┤
   │◄────────────────────────────┤  remembers 140.82.121.4          │
   │                             │                                  │
   │  address of evil.example?   │                                  │
   ├────────────────────────────►│  no rule permits the name        │
   │  no such name               │                                  │
   │◄────────────────────────────┤                                  │
```

- **The filter answers refused questions itself.** The guest gets an error at once instead of a
  timeout, and cannot send data to other hosts in the names that it asks for.
- **Only the response to an open question counts.** It must come from the name server, and must
  repeat the number, the port and the name of the question.
- **Private addresses in a response are ignored.** The owner of a domain chooses its addresses, and
  could choose an internal service of the operator.
- **An address remains permitted for one hour after the last packet to it,** or for its TTL if that
  is longer, up to 24 hours. An address that is permitted at the start of a pause of the VM remains
  permitted for at least one hour after the pause.
- **Several threads can use the filter**, one for each queue pair of a card. A thread that receives
  frames holds a shared lock, and the sender of a question takes it exclusively. A response can thus
  never arrive in a pass that began without an open question.
- **A change of the rules waits for no frame.** After a restore, a frame can be in memory that a
  memory server has not provided yet. A frame that is being sent during the change can still leave
  under the previous rules, and all later ones are subject to the new rules.
- **All state is bounded:** 1,024 addresses, 64 open questions and 16 unsent errors. A new address
  or question replaces the oldest.
- **Snapshots and forks contain the addresses,** because the guest continues to use them.

**Attempts to circumvent the filter:**

| Attempt | Protection |
|---|---|
| Modify the frame after the check | the checked copy is sent, not the memory of the guest |
| Let the host write a checksum over the destination | only the correct position for TCP or UDP is accepted |
| Hide the port in a fragment | a fragment without a port matches only rules without ports |
| Redirect the packet with IP options | packets with options are dropped |
| Change a DNS response before the filter reads it | while a response is expected, incoming frames go to Kiln's own memory first |
| Look up a name with a dot within a label, such as `x.github` in front of `com` | unusual bytes are replaced, so the name matches no rule |

A forged source address is not checked here. The network rules of the host drop such packets.

## How it fails

- **An invalid rule** is rejected when the spec is parsed, with a message that shows the valid
  syntax.
- **A dropped frame** looks to the guest like a lost packet. A program receives a timeout, and no
  error message. The metric
  `kiln_network_refused_frames_total` counts these frames.
- **A lookup of a refused name** fails in the guest with "no such name".
- **DNS over TCP or HTTPS** is not read. The guest then cannot reach the addresses, because the
  filter does not know them.
- **The VMM process is compromised.** The filter is part of this process, so it then provides no
  protection. An operator who needs a barrier outside the process can add firewall rules on the
  host.

**Limitations.** A name permits its addresses, and with them all other sites at the same addresses,
such as those of a content delivery network. The filter applies only to networks that
Kiln creates. On a user-provided tap device, other hosts can open connections to the guest, which a
filter without connection tracking cannot handle.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 have no egress filter. Their users add firewall rules
for the tap device on the host.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | `PacketFilter`, and the decision for a frame |
| `packet.rs` | the header parser |
| `destination.rs`, `service.rs` | the rules and their syntax |
| `domain_name.rs` | names, and patterns such as `*.github.com` |
| `datagram.rs` | the UDP frames with DNS messages |
| `dns.rs` | the parser for DNS messages |
| `lookups.rs` | the open questions and the permitted addresses |
| `internet.rs` | the list of networks that are not public |

## Tests

```bash
cargo test -p kiln-packet-filter
```

- The unit tests cover each rule, and each attempt in the table above that concerns this crate.
- A property test generates arbitrary headers. With one rule, only frames for its address and port
  may pass, and replies to the host.
- Another property test sends arbitrary DNS messages. Only permitted names may add addresses.
- The fuzz target `packet_filter` combines questions, responses, pauses and restores.
- `crates/kiln-vmm/tests/linux_guests/reach.rs` tests the rules with a Linux guest.

## Design decisions

- [0089](../../docs/decisions/0089-what-a-guest-may-reach.md): the filter, its measurements, and
  rejected alternatives
- [0121](../../docs/decisions/0121-egress-rules-with-domain-names.md): rules with domain names
