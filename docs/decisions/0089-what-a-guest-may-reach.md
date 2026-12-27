# 0089: Guest egress allowlist

**Context.** A guest on a Kiln-managed network can reach everything that the host can (decision
0038). Operators who run third-party code want less: typically the internet without the private
networks, or nothing at all once everything is installed. Every product that rents out such guests
offers this. Firecracker and Cloud Hypervisor leave it to whoever creates the tap device.

**Choice.** `reach`, an allowlist of destinations for guests on Kiln-managed networks.

- **Kiln filters the frames itself** before it writes them to the tap device. It already handles
  every frame. The list can therefore change through the API while the VM runs, in an unprivileged,
  sandboxed process. Changing rules in the kernel requires `CAP_NET_ADMIN`, which a jailed VM must
  not have.
- **The filter is stateless.** The namespace's packet rules admit only host-initiated traffic and
  replies to the guest. It is therefore easy to state what the guest may send without an entry: TCP
  segments to the host end that do not open a connection, and ping replies. No state grows with
  guest activity, and a new list applies to existing connections.
- **Allow entries only,** in any order. Deny rules depend on ordering and lead to holes. What users
  want to deny is mostly "everything private", so there is a keyword for the rest: `internet`.
- **An empty list allows nothing,** and no list allows everything. The SDKs distinguish the two.
- **Inspected bytes are copied first, and the copy is sent.** Otherwise, a guest could modify its
  memory between the check and the system call that sends the data.
- **The checksum offset is validated.** A guest can ask the host to compute a checksum and specify
  where to store it. This happens after all rules, including the kernel's, so it could change the
  destination of an allowed packet.
- **Unrecognised traffic is dropped:** protocols other than IPv4 and ARP, IP options, and fragments
  without a port when a port matters.
- **`kiln update`** changes a VM through the fields of its spec. `kiln resize` remains limited to
  resizing.

**Rejected.**

- *Kernel rules (nftables) in the namespace.* They would hold even against a process that a guest
  has compromised. However, they could not change in a jail, and Kiln could never allow domain
  names, which requires seeing the DNS responses. Users who need that barrier can put it around a
  tap device.
- *The same filter for externally managed tap devices.* Anybody may open a connection there, so Kiln
  would have to track connections. The host's firewall already does that.
- *Domain names, such as `github.com`.* Users want them, but they need more design: which DNS server
  is trusted, how long an address remains valid, and what else is hosted at it. Decision
  [0121](0121-egress-rules-with-domain-names.md) has added them since.

**Cost.** Without `reach`, one check for a list on each pass over the queue. With it, the first 60
bytes of each frame are copied and compared with a few entries.

Measured on an Intel Pentium J5040 server on 23 December 2026, with a script rather than the
harness: one VM sends to the host over TCP for two seconds at a time, and the rules alternate
between `everything` and three entries, 12 times each. The medians are 13.15 and 12.99 Gbit/s. The
95% confidence interval of the difference is -0.34 to +0.10, so a cost of up to 3% is possible and
none is proven.
