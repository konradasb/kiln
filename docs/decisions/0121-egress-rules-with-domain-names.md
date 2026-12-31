# 0121: Egress rules with domain names

**Context.** The [egress allowlist](0089-what-a-guest-may-reach.md) contained only addresses. Users
think in names: an agent may use `github.com` and a package registry, and nothing else. The
addresses of such sites change, so a list of addresses is soon wrong. Firecracker 1.19.0 and Cloud
Hypervisor 55.0 have no egress filter. Decision 0089 left three questions open: which name server is
trusted, how long an address remains valid, and what else is hosted at it.

**Choice.** `reach` accepts names: `github.com`, `*.github.com` and `tcp:github.com:443`.

- **The trusted name server is the one that Kiln provides,** at 198.18.0.1. All frames between it
  and the guest already pass through Kiln, on automatic and on userspace networks. The filter reads
  the UDP messages, and permits the addresses in the response to a question that it has seen.
- **A name in the list permits looking it up,** and nothing else does except `dns`, `internet` and
  `everything`. DNS questions leave the host, so a guest could otherwise send data in names of its
  own domain.
- **Kiln answers refused questions with `NXDOMAIN`.** A dropped question would delay each program by
  several timeouts of its resolver. The response has no SOA record, so resolvers do not cache it,
  and a changed list applies at the next lookup.
- **Private addresses in responses are ignored.** The owner of a domain chooses its addresses
  (DNS rebinding). An internal service needs an entry for its network as well as for its name.
- **The records of an alias count for the name in the question.** The name server is trusted to
  return the right chain. Every site on a content delivery network has such aliases.
- **An address remains permitted for one hour after the last packet to it,** or for its TTL if that
  is longer, up to 24 hours. The TTL limits only how long a resolver may cache a record. Connections
  often live longer, and many programs keep addresses for longer.
- **The time of a pause does not count.** Snapshots and forks contain the permitted addresses,
  because the memory of the guest contains them too. A reboot discards them.
- **Names are compared by the filter at each packet.** `kiln update` therefore also withdraws the
  addresses of a removed name, including those of open connections.
- **All state is bounded:** 1,024 addresses, 64 open questions and 16 unsent denials. A guest that
  exceeds a limit loses its own oldest entries.
- **While a response is expected, incoming frames go to memory of Kiln first.** Otherwise they go
  directly to guest memory, and the guest could change a response before the filter reads it. This
  state ends with the response, or after 30 seconds.

**Accepted.** A name permits an address, and all sites at this address. The documentation says so.

**Rejected.**

- *Reading the server name of TLS connections.* It would distinguish the sites at one address, but
  only for honest guests: the guest chooses this name, and can encrypt it (ECH). It would also need
  the state of each TCP connection. An operator who needs this guarantee needs a proxy that
  terminates TLS.
- *Resolving the names on the host, with a timer.* Large sites return different addresses for each
  question, so the guest would often get an address that Kiln does not know.
- *A complete resolver in Kiln.* The VM process would need access to the network, and the guest
  would gain nothing.
- *DNS over TCP.* The filter would have to reassemble the stream. A response of 512 bytes, the
  minimum that every resolver accepts, has room for about 30 addresses of one name.

**Cost.** Measured on an Apple M4 on 24 December 2026 with a small program that calls only the
filter. The values are medians of 31 series of 200,000 calls:

| Operation | Time |
|---|---|
| Check of a sent frame, three rules with addresses | 7.7 ns |
| Check of a sent frame, three rules with names and 1,000 permitted addresses | 38.3 ns |
| Additional work for each received frame | 4.0 ns |

The effect on the throughput of a network has not been measured.
