# 0300: Limit of connections per guest

**Context.** Linux tracks each connection that it translates, in the namespace of the VM and on the
host. The table of the host has room for `nf_conntrack_max` connections, 262,144 on hosts with
more than 4 GiB of memory. All programs of the host share this table, so one
guest must not be able to use all of it.

**Choice.** A guest can have an eighth of `nf_conntrack_max` connections, and at least 1,024. With
the usual table, these are 32,768. Packets of further connections are dropped. Existing connections
and those that the host opens to the guest are not affected.

- **The namespace of the VM enforces the limit**, so the host never sees the excess connections.
- **A set of nftables contains the connections.** Linux also tracks a connection for some time after
  its end: 2 minutes for TCP. The set therefore keeps each entry for at least as long as the host
  with its default timeouts. Each packet extends the time of its entry, which takes one lookup in a
  hash table.
- **The kernel enforces the size of the set** with an atomic counter, and removes expired entries.
- **An eighth** is far more than a usual server needs, and leaves room for the host when several
  guests reach their limits. A guest can open about 270 short TCP connections per second without a
  pause, because each occupies its entry for 2 minutes.
- **No field in the spec.** A busy server needs a larger `nf_conntrack_max` anyway, and the limit
  follows it. Kiln reads the value when it creates the network.

**Rejected.**

- **`ct count`.** It counts the connections in a list, which it searches for each new one. It also
  ignores TCP connections that have ended, although the host still tracks them.
- **A lower `nf_conntrack_max` in the namespace.** The setting is the same for all namespaces, and
  only the host can change it.
- **A limit on new connections per second.** It restricts short bursts, but not slow growth.
- **A limit in the VM process.** It would need its own connection tracking, and would not apply with
  vhost-net.

**Limits.**

- Eight guests at their limits fill the table together. Hosts with many untrusted
  guests should raise `nf_conntrack_max`.
- If the host has longer timeouts than the defaults, a guest can occupy more entries than its limit.
- No metric counts the dropped packets. The VM process has no privilege to read the counters of
  nftables.
- The limit does not apply to tap devices that the user creates, or to passt, which opens sockets
  for its connections.
