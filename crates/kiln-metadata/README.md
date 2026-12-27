# kiln-metadata

Instance metadata service for the guest, at 169.254.169.254.

**Used by** `kiln-net` · **Linux only** · **No `unsafe`**

## The problem

All VMs of one image are identical when they boot. Each needs to learn its host name, its SSH keys
or its task. Cloud providers solve this with a service at a fixed address, and cloud software such
as `cloud-init` and the SDKs of AWS already know how to use it.

A normal web server on the host would need a network connection between host and guest, a separate
process, and a way to determine which VM is asking. This crate is the service in the VMM itself. It
needs none of these, and consists of about 1,100 lines including comments.

## Background: metadata services

**The address.** 169.254.169.254 is a link-local address, which no router forwards. All major clouds
use it.

**Tokens.** The first version of the service on EC2 answered any `GET` request. Attackers exploited
this with *server-side request forgery*: a web application in the guest that fetches URLs for its
users can be made to fetch this address, and returns credentials. Version 2 requires a token, which
a client obtains with a `PUT` request and sends as a header. An attacker who controls only a URL can
do neither.

**Frames.** The guest's virtio-net device passes Ethernet frames to the VMM. An HTTP request at this
level is a sequence of frames with Ethernet, IP and TCP headers. Before the first one, the guest
asks for the MAC address of the service (ARP).

## How it works

```mermaid
flowchart LR
    guest["guest:<br>curl 169.254.169.254"] --> net["kiln-net"]
    net -->|other addresses| tap["tap device"]
    net -->|169.254.169.254| frame
    subgraph this crate
        frame["frame<br>Ethernet, ARP, IP"] --> connection["connection<br>TCP"]
        connection --> answer["answer<br>HTTP, tokens"]
        answer --> document["document<br>JSON"]
    end
    document -.->|response frames| guest
```

`kiln-net` checks the destination of each frame that the guest sends. Frames for the service do not
reach the network of the host. The responses are placed in the guest's receive queue among the
frames from the network.

**The requests:**

```bash
token=$(curl -X PUT -H "X-metadata-token-ttl-seconds: 60" http://169.254.169.254/latest/api/token)
curl -H "X-metadata-token: $token" http://169.254.169.254/hostname
```

- **The metadata is a JSON document** in the spec of the VM. A path selects a value in it. An object
  is returned as a list of its fields, and with `Accept: application/json` as JSON.
- **The TCP implementation is minimal.** Both ends are on one host, so frames arrive in order and
  are lost only if the guest drops them. There are no timers and no congestion control. A connection
  carries one request.
- **The service has no fixed network configuration.** It responds to the address from which it was
  asked. It therefore works with any tap device, in a jail and in each child of a fork.

**Limits.** The guest is untrusted, so all state that it can create is bounded:

| State | Limit |
|---|---:|
| Connections | 16 |
| Size of a request | 8 KiB |
| Valid tokens | 1,024 |
| Pending frames without a connection | 16 |
| Lifetime of a token | 6 h |

A new connection or token beyond the limit replaces the oldest. Only the guest itself is affected.

**Other protection.** Responses have an IP hop limit of 1, so a container with a separate network in
the guest does not receive them. A request through a proxy (`X-Forwarded-For`) gets no token.

**Cost for other VMs.** Without metadata in the spec, `kiln-net` does not check the frames.
Throughput and latency of such a VM did not change measurably when the service was added ([decision
0091](../../docs/decisions/0091-metadata.md)).

## How it fails

- **An invalid request** receives an HTTP error with an explanation: 400, 401, 403, 404, 405 or 431.
- **An invalid frame** is ignored, like a frame that a network drops.
- **The guest drops the last frame of a response,** because it has no free memory. The service has
  no timer to repeat the frame. The response stalls until the guest sends a TCP keepalive probe.
- **The metadata changes during a request.** The client receives the old document or the new one,
  but never a mixture.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0. Cloud Hypervisor 55.0 has no metadata service.

| | Kiln | Firecracker |
|---|---|---|
| Implementation | minimal TCP endpoint in the VMM | TCP endpoint with retransmission timers in the VMM |
| Tokens | required | optional; the default is version 1 without tokens |
| Metadata in a snapshot | included, can be replaced at restore | not included |
| Connections | 16 | 30 |

## Code map

| File | Contents |
|---|---|
| `service.rs` | `MetadataService`: frames in, frames out |
| `frame.rs` | Ethernet, ARP, IPv4 and TCP headers |
| `connection.rs` | the state of a TCP connection |
| `answer.rs` | HTTP requests and responses |
| `tokens.rs` | the tokens |
| `document.rs` | paths in the JSON document |

## Tests

```bash
cargo test -p kiln-metadata    # on Linux
```

- A simulated guest implements the other end of TCP. A property test varies segment sizes, window
  sizes and lost frames, and expects the complete response each time.
- The fuzz target `metadata` sends arbitrary frames.
- The tests of `kiln-vmm` request metadata from a Linux guest.

## Design decisions

- [0091](../../docs/decisions/0091-metadata.md): a service in the VMM, required tokens, and rejected
  alternatives
