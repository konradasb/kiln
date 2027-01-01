# Networks

A network card of a VM is a virtio network device. `--net` without a value gives the VM a network of
its own:

```sh
kiln run --net -f vm.toml
kiln run --net ports=8080:80 -f vm.toml     # port 80 of the guest, as 8080 on the host
kiln run --net reach=internet -f vm.toml    # no access to private networks
```

Kiln connects the card to one of three kinds of network:

| `backend` | Network | Host privileges |
|---|---|---|
| `automatic`, or `--net` without a value | A network that Kiln creates for the VM and removes with it | `CAP_NET_ADMIN` and `CAP_SYS_ADMIN` |
| `user` | [Userspace networking](#userspace-networking) with passt | none |
| `tap` | A tap device that you created | none, if the device belongs to the user |

On [macOS](macos.md#networks), only `user` is available, with gvproxy instead of passt.

## Configuration

Each `[[networks]]` table, or each `--net`, adds a card:

```toml
[[networks]]
backend = "automatic"
reach = ["internet"]
```

The reference lists the [fields of a network card](vm.schema.json#networks).

A card can also be [added to a running VM](hotplug.md#adding-a-network-card) and removed from it.

## The address of the guest

On the first two backends, the guest has the address 198.18.0.2/30, and its gateway and DNS server
are at 198.18.0.1. It receives them in two ways:

- **From the kernel arguments**, if the VM has no `boot.initramfs`. Kiln then adds `ip=` and
  `net.ifnames=0`. With the latter, the card keeps the name `eth0`.
- **By DHCP.** Guests with an initramfs, which include those with the kernel of a distribution, need
  a DHCP client such as `systemd-networkd`, NetworkManager or `udhcpc`.

If a VM has several such networks, only the first one configures the guest, because all of them use
the same addresses.

## Userspace networking

A user without privileges can give a VM a network, and publish ports of the guest on the host. This
requires [passt](https://passt.top), which distributions package under that name. On macOS, it
requires [gvproxy](macos.md#networks) instead:

```sh
kiln run --net backend=user -f vm.toml                    # outgoing connections only
kiln run --net ports=8080:80 -f vm.toml                   # 127.0.0.1:8080 forwards to port 80
kiln run --net ports=0.0.0.0:8080:80+udp:5353:53 -f vm.toml
```

In a spec, `ports` is a list:

```toml
[[networks]]
backend = "user"
ports = ["8080:80", "udp:5353:53"]
```

A port has the form `[tcp:|udp:][ADDRESS:]HOST:GUEST`. Without an address, only programs on the host
can connect. Ports below 1024 on the host require root.

The guest cannot reach services that listen only on the host's loopback interface.

This list describes networks on Linux. [VMs on a Mac](macos.md#networks) has the differences.

- **Throughput** is lower than on an automatic network: up to 5 Gbit/s in each direction on a
  Pentium J5040, compared with 12 Gbit/s. The server was in another network namespace, and neither
  network uses [vhost-net](#vhost-net) ([decision 0092](decisions/0092-userspace-networking.md)).
- **Use passt from May 2026 or later.** With older versions, such as the one in Debian 13, every
  upload stalls for about 0.6 s, and a slow link is not fully used: 30 instead of 190 Mbit/s on a
  link with 200 Mbit/s and a round trip of 10 ms. `kiln doctor` reports an old version.
- **An upload can starve beside a fast download**, because passt drops frames that its socket to
  Kiln has no room for. A larger limit on the host prevents this:
  `sysctl net.core.wmem_max=4194304`. This is not necessary if Kiln has `CAP_NET_ADMIN`.
- **A restored VM** publishes the ports of the saved VM. Choose others with
  `--net net0=ports=8081:80` if that VM is still running.
- **A forked child** has its own network. The published ports remain with the parent. Choose others
  with `kiln fork --net net0=ports=8081:80,8082:80`, one for each child.
- **`ping`** needs permission from the host: `sysctl net.ipv4.ping_group_range`.
- **Early connections hang.** passt accepts a connection to a published port before the guest has
  booted, and closes it after 10 seconds. Clients should use a timeout and try again.
- **If passt ends unexpectedly,** the guest has no network until the VM starts again. The log of Kiln
  then contains the warning `the guest has lost a network`. The VM continues to run.
- **In a jail**, Kiln cannot start passt. Connect the VM to [a running
  one](#connecting-to-a-running-passt).

### Connecting to a running passt

With `socket`, Kiln does not start passt, but connects to a process that is already running. This is
the way to give a [jailed](jail.md#networking) VM a userspace network:

```sh
passt --socket /srv/web/passt.sock --one-off --ipv4-only --no-map-gw \
  --address 198.18.0.2 --netmask 30 --gateway 198.18.0.1 --dns-forward 198.18.0.1 \
  --mtu 65520 --tcp-ports 127.0.0.1/8080:80
```

```toml
[[networks]]
backend = "user"
socket = "/srv/web/passt.sock"
```

- **The addresses must be those of the example.** Kiln configures the guest with them, and applies
  `reach` to them. Give the guest other addresses only if you also set `boot.arguments`. With
  `reach`, Kiln also answers the DHCP requests of the guest, instead of passt.
- **`--no-map-gw`** keeps the guest away from services on the loopback interface of the host.
- **passt publishes the ports**, so the spec cannot contain `ports`.
- **One VM per process.** passt closes the connection of a second client. A restored VM therefore
  needs its own socket (`--net net0=socket=PATH`) if the saved VM still runs. A forked child gets a
  passt process from `kiln fork`.
- **`--one-off`** ends passt with the VM. Without it, passt waits for the next client, such as the
  same VM after `kiln start`.
- **Without `--one-off`, use passt from 11 September 2025 or later.** Older versions, from November
  2024 on, have a defect: they crash if a connection to a published port arrives while no VM is
  connected. Debian 13 contains such a version. With `--one-off`, passt ends with the VM, so the
  defect has no effect. The passt processes that Kiln starts are not affected either.
- **Other programs** with the protocol of QEMU's `stream` network backend work too.

## Guest egress policy

By default, the guest can reach everything the host can: the internet, but also the host's private
networks, its other services, and the address at which cloud providers serve credentials to
instances. That is too much access for a guest that runs untrusted code. Restrict it with `reach`:

```sh
kiln run --net reach=internet --name web -f vm.toml                  # no private network
kiln run --net 'reach=github.com+*.npmjs.org' --name web -f vm.toml  # only these sites
kiln run --net reach=dns+tcp:10.0.0.5:5432 --name web -f vm.toml     # only these
kiln run --net 'reach=[]' --name web -f vm.toml                      # nothing
```

In a spec, `reach` is a list:

```toml
[[networks]]
backend = "automatic"
reach = ["tcp:github.com:443", "tcp:10.0.0.5:5432"]
```

| Entry | What it allows the guest to reach |
|---|---|
| `internet` | All addresses outside private and other special-purpose ranges, plus the DNS server |
| `dns` | The DNS server that Kiln provides to the guest, at 198.18.0.1 |
| `github.com` | The public addresses of this name, over any protocol. The guest can look up the name |
| `*.github.com` | The same for all names below `github.com`, but not for `github.com` itself |
| `tcp:github.com:443` | This port of the name's addresses, over TCP only |
| `10.0.0.0/8` | All of these addresses, over any protocol |
| `10.0.0.5:443` | This port, over TCP and UDP |
| `tcp:10.0.0.5:8000-8080` | These ports, over TCP only. `udp:` does the same for UDP |
| `everything` | Everything the host can reach, as without `reach` |

Traffic that no entry matches does not leave the VM. The list is an allowlist: there are no deny
entries, so the order of entries has no effect.

### Domain names

Kiln reads the DNS messages between the guest and its DNS server at 198.18.0.1. An address becomes
reachable when the DNS server returns it for a name in the list.

- **The guest can look up only the names in the list.** Kiln answers queries for other names itself,
  with the error `NXDOMAIN`, and drops messages that are not a query for a single name. A guest can
  therefore not send data to other hosts in DNS queries. The entries `dns` and `internet` allow
  queries for any name.
- **The guest must use this DNS server, over UDP.** Kiln cannot read DNS over HTTPS or DNS over TCP.
  Images that contain their own `/etc/resolv.conf` with another server need a change.
- **Aliases need no entry.** If `github.com` is a CNAME record for another name, the addresses of
  that name are reachable.
- **Private addresses need their own entry.** Whoever controls a domain chooses its addresses, and
  could choose one in your network. For an internal service, list the name and the network:
  `reach = ["db.corp.example", "tcp:10.0.0.0/24:5432"]`.
- **An address stays reachable for one hour after the last packet to it,** or for the TTL of its DNS
  record if that is longer, up to 24 hours. Open connections continue to work, and so do programs
  that keep an address for longer than its TTL.
- **Snapshots and forks contain the reachable addresses,** so a clone can use its cached addresses
  and does not have to look them up again.
- **Names must be looked up while they are in the list.** After `kiln update` adds a name, a guest
  that has the address in its cache can reach it only after the next lookup.

**A name is not an identity.** Many sites share the addresses of a content delivery network. A guest
that may reach one of them can also send requests for the others to the same address. Kiln does not
inspect TLS connections, whose server name the guest could forge or encrypt. If the guest holds
secrets, prefer names whose addresses serve only one operator, or route its requests through a proxy
that you control.

### Updating a running VM

```sh
kiln run --detach --net --name job -f vm.toml
kiln exec job -- npm install
kiln update job --net 'reach=[]'
kiln exec job -- node untrusted.js
```

`PATCH /v1/vms/{vm}` does the same: `{ "networks": { "net0": { "reach": [] } } }`. Once the response
arrives, the new list applies to everything the guest sends, including traffic on connections that
are already open. The update involves nothing on the host, so it needs no privileges and also works
in a [jail](jail.md).

From then on, the VM's spec contains the new list. Snapshots and forked clones inherit it, and each
of them can be given a different one. After `kiln update`, the list also applies when `kiln start`
starts the stopped VM again. A [change over the API](api.md#changes-to-a-running-vm) does not.

### Caveats

- **The host can always reach the guest.** TCP connections initiated by the host work, and so does
  `ping`, whatever the list says. Only the host can reach a guest on such a network.
- **Published ports and `reach`.** Replies to a client on another host leave the VM only if `reach`
  lists the client's address.
- **UDP replies need an entry,** also for a client on the host, because Kiln cannot distinguish them
  from requests. On a userspace network, the guest sees the clients of a published port on the host
  as 198.18.0.1. For a published UDP port, add `udp:198.18.0.1:1024-65535`.
- **`dns` and `internet` allow queries for any name,** and a DNS query can exfiltrate data, for
  example in `secret.example.com`. If that matters, list the [names](#domain-names) instead.
- **`internet` includes the host's public address,** if it has one. The guest can reach services
  that listen on that address from the inside, a path on which a firewall may not expect any
  clients.
- **Vsock is not a network.** A guest can reach the sockets in `vsock.host_ports`, and no others.
- **IPv4 only,** like all networks that Kiln creates. Packets with IP options do not leave
  the VM. If the entry specifies a port, non-initial IP fragments do not leave either.
- **Your own tap device has no such rules.** Kiln rejects `reach` there, because it cannot tell who
  is allowed to initiate a connection. Add rules to the host's packet filter instead. A VM that had
  `reach` rules cannot be restored or forked onto a tap device, unless its `reach` is
  `["everything"]`.
- **The VM's process enforces the rules, not the host kernel.** The rules are effective against the
  guest. An attacker who has escaped the guest and taken over that process can bypass them. If the
  rules must hold even then, give the VM a tap device in a network that the host guards.

The `kiln_network_refused_frames_total` counter in the [metrics](metrics.md) counts the frames that
were not allowed to leave. If a guest cannot reach something that it should, check this counter
first.

## Limit of connections

Linux has one table for the connections of all guests on automatic networks and of the host. Each
guest can use an eighth of it: 32,768 connections on most hosts
([decision 0300](decisions/0300-limit-of-connections-per-guest.md)). Packets that would start
another one are dropped.

- **Connections that the host opens to the guest** do not count.
- **Closed connections count for 2 more minutes.** A guest can therefore open about 270 short
  connections per second without a pause.
- **For a higher limit,** raise `net.netfilter.nf_conntrack_max` on the host before the VM starts.
- **Hosts with many untrusted guests** need a higher value too, because eight guests at their
  limits fill the table.

Each new address in a network that the host is directly connected to also occupies an ARP entry of
the host for a while. `reach=internet` keeps guests from private networks.

## Queues

A network card has one queue pair by default: one queue for each direction. For a guest with several
vCPUs, add a pair for each of them, so that they send and receive in parallel:

```toml
[cpu]
count = 4

[[networks]]
backend = "automatic"
queues = 4
```

- **`queues`** is from 1 to 64. Linux uses at most one pair for each vCPU. A connection stays in one
  pair, so only guests with several connections become faster.
- **`io.workers`** is independent of it: the number of host threads that serve all devices. The
  default is one thread, which is sufficient for most networks. More threads need free CPUs on the
  host.
- **The pairs share one card.** Its rate limits and its egress policy apply to all pairs together.
- **A tap device** that you create needs the flag `multi_queue`:
  `sudo ip tuntap add dev tap0 mode tap multi_queue user $USER`. A card with one pair can use such a
  device too. Two VMs cannot use one device. On a host with a kernel before Linux 6.10, Kiln
  detects this error only if the device is up.
- **Not available** for the backend `user`, and for a tap device that is passed as a
  [file descriptor](INTERFACE.md#file-descriptors-in-place-of-paths).

The number of pairs cannot change in a snapshot, but `io.workers` can.

## vhost-net

By default, a thread of Kiln moves the frames between the guest and the tap device. The host kernel
can do this itself, with its driver vhost-net:

```toml
[[networks]]
tap = "tap0"
vhost = true
```

Medians of 5 runs for a guest with 1 vCPU on a Pentium J5040. The peer is on the host, directly at
the other end of the tap device:

| | Kiln | vhost-net |
|---|---:|---:|
| TCP request and response | 43.6 µs | 37.3 µs |
| TCP, guest to host | 13.3 Gbit/s | 16.2 Gbit/s |
| TCP, host to guest, zero-copy sender | 29.8 Gbit/s | 34.1 Gbit/s |
| 64-byte UDP datagrams, guest to host | 284,000/s | 351,000/s |
| 64-byte UDP datagrams, host to guest | 237,000/s | 174,000/s |

- **Use it** for services that answer many requests one after the other, or that send much data. Do
  not use it for guests that mainly receive small datagrams, or for [untrusted
  guests](threat-model.md#networks): the kernel then processes the guest's queues itself.
- **CPU time.** After each event, the kernel thread polls for up to 20 µs before it sleeps. At 1,000
  packets per second, this takes about 4% of a CPU. Do not pin the VM to a single CPU: the kernel
  thread would then delay the vCPU.
- **The host** needs `/dev/vhost-net` (`modprobe vhost_net`), and the user that runs Kiln needs
  access to it. For a [fork](forks.md) and for a card that is [added to a running
  VM](hotplug.md), this is the user that runs the command or the SDK.
- **Only for the backend `tap`.** vhost-net cannot be combined with rate limits for the card, the
  [metadata service](metadata.md) or `memory.max`. Use `tc` on the tap device to limit the traffic.
- **Kiln takes over** while it must observe the memory of the guest. The connections continue, at
  the speed of the first column:
  - during a snapshot of a running VM;
  - from the first snapshot on with `memory.track_changes = true`;
  - after a restore that loads memory on demand. A restore with `--load eager` avoids this;
  - in the child of a fork, if the client that forks the VM cannot open `/dev/vhost-net`, or if the
    process of the VM is still from Kiln 1.0. `vhost` is then `false` in the spec of the child.
- **Metrics** do not include the card. Its tap device has counters: `ip -s link show tap0`. `RX`
  counts what the guest has sent, and `TX` what it has received. [Decision
  0234](decisions/0234-vhost-net-in-children-and-for-added-cards.md) gives the reasons.

## API

`PATCH /v1/vms/{vm}` changes a card of a running VM. Cards are keyed by their IDs:

| Field | Effect |
|---|---|
| `networks.ID.reach` | Changes [what the guest may reach](#updating-a-running-vm) |
| `networks.ID.receive_rate_limit`, `networks.ID.send_rate_limit` | Replaces a [rate limit](disks.md#rate-limits) |

`PUT` and `DELETE` requests [add and remove cards](hotplug.md#api).

## Internals

| Crate | Content |
|---|---|
| [`kiln-net`](../crates/kiln-net/README.md) | the virtio-net device |
| [`kiln-tap`](../crates/kiln-tap/README.md) | tap devices |
| [`kiln-host-network`](../crates/kiln-host-network/README.md) | automatic networks: a network namespace, a tap device and NAT |
| [`kiln-user-network`](../crates/kiln-user-network/README.md) | userspace networking with passt or gvproxy |
| [`kiln-packet-filter`](../crates/kiln-packet-filter/README.md) | the egress policy |
| [`kiln-dhcp`](../crates/kiln-dhcp/README.md) | the DHCP server |
| [`kiln-vhost`](../crates/kiln-vhost/README.md) | the interface to vhost-net |

Decision records:

- [0015](decisions/0015-network-on-a-tap-device.md): Tap device networking
- [0038](decisions/0038-a-network-for-each-vm.md): Per-VM networking
- [0089](decisions/0089-what-a-guest-may-reach.md): Guest egress allowlist
- [0092](decisions/0092-userspace-networking.md): Userspace networking
- [0121](decisions/0121-egress-rules-with-domain-names.md): Egress rules with domain names
- [0131](decisions/0131-several-queue-pairs-for-networks.md): Several queue pairs for networks
- [0132](decisions/0132-vhost-net-as-an-option.md): vhost-net as an option
- [0144](decisions/0144-connection-to-a-running-passt.md): Connection to a running passt
- [0186](decisions/0186-dhcp-for-automatic-networks.md): DHCP for automatic networks
- [0216](decisions/0216-polling-by-vhost-net.md): Polling by vhost-net
- [0234](decisions/0234-vhost-net-in-children-and-for-added-cards.md): vhost-net in children and for
  added cards
- [0264](decisions/0264-userspace-networking-on-macos.md): Userspace networking on macOS
