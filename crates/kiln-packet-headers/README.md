# kiln-packet-headers

Ethernet, IPv4 and UDP headers of packets that Kiln sends to a guest.

**Used by** `kiln-dhcp`, `kiln-metadata` and `kiln-packet-filter` · **Any operating system** · **No
`unsafe`**

## The problem

Three parts of Kiln answer some frames of the guest themselves, without the network of the host:

| Crate | Response |
|---|---|
| [`kiln-dhcp`](../kiln-dhcp/README.md) | the address of the guest, over UDP |
| [`kiln-metadata`](../kiln-metadata/README.md) | the metadata of the VM, over TCP |
| [`kiln-packet-filter`](../kiln-packet-filter/README.md) | the refusal of a DNS question, over UDP |

A UDP response starts with 42 bytes of headers. The guest drops the packet without an error message
if its size or the checksum of its IPv4 header is wrong. This crate therefore contains the only
implementation of both.

## Background: headers and checksums

Each layer of a network puts its header in front of the content:

```text
┌──────────┬──────────┬─────────┬─────────┐
│ Ethernet │ IPv4     │ UDP     │ content │
│ 14 bytes │ 20 bytes │ 8 bytes │         │
└──────────┴──────────┴─────────┴─────────┘
```

IPv4, TCP and UDP use the same checksum (RFC 1071): the inverted sum of all 16-bit words in
one's-complement arithmetic. The receiver computes the sum over the data with its checksum, and
expects zero. IPv4 requires the checksum of its header. The checksum of UDP over IPv4 is optional.

## How it works

- `checksum` computes the checksum of several parts, such as the pseudo header, the header and the
  payload of a TCP segment. The parts do not have to be copied into one buffer.
- `Ipv4Header` contains the fields that differ between the users of this crate, and `to_bytes`
  computes the checksum.
- `UdpFrame` is a complete frame. It has no UDP checksum, because the frame reaches the guest in
  memory, where transmission errors do not occur.

`kiln-dhcp`, `kiln-metadata` and `kiln-packet-filter` have parsers of their own, because they accept
different frames. The filter, for example, also has to examine fragments.

## How it fails

`UdpFrame::to_bytes` returns no frame if the content exceeds 65,507 bytes, the limit of an IPv4
packet. No other function fails.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 has a module for the headers of Ethernet, ARP, IPv4 and TCP (`dumbo`), which its
metadata service uses. Cloud Hypervisor 55.0 sends no packets of its own to a guest.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | header sizes, protocol numbers and the checksum |
| `ipv4.rs` | `Ipv4Header` |
| `udp.rs` | `UdpFrame` |

## Tests

```bash
cargo test -p kiln-packet-headers
```

The tests compare the checksum with the example in RFC 1071, and the headers with known packets.
