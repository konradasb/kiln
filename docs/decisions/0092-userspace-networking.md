# 0092: Userspace networking

**Context.** An automatic network requires `CAP_NET_ADMIN` and `CAP_SYS_ADMIN` (0038), and a tap
device has to be created by root. A user without privileges can run VMs, but cannot connect them.
Firecracker (#5816) and Cloud Hypervisor have requests for userspace networking and no support.

**Choice.** `backend = "user"` connects a network card to [passt](https://passt.top), which
terminates the guest's connections and opens ordinary sockets on the host instead.

- **Kiln starts passt itself**, one process per card, and passes it one end of a socket pair. passt
  forks into the background once it is ready, and exits when the other end is closed. Nothing is
  left behind after `kill -9`, and Kiln does not have to track the process.
- **Frames travel over a stream socket**, each preceded by its length. The socket carries no offload
  metadata, so the card offers the guest neither checksum nor segmentation offloads. An MTU of
  65,520 bytes makes up for most of that.
- **The guest addresses are those of an automatic network.** The kernel's `ip=` argument, `reach`
  and the DNS server at 198.18.0.1 work unchanged. DNS also works if the host's resolver listens
  only on the loopback interface, as systemd-resolved does.
- **The host's loopback interface is out of reach.** By default, passt maps the gateway address to
  it, which would expose local databases and other services to the guest.
- **Published ports bind to 127.0.0.1 unless an address is given.** Docker's default of all
  interfaces has exposed many services by accident.
- **Kiln announces the guest's MAC address to passt.** Until passt has received a frame, it sends to
  the broadcast address, and Linux discards such frames if they carry TCP. A restored guest that
  sends nothing would never be reached.
- **Children of a fork publish no ports**, because their parent has them. Everything else works: the
  client starts one passt process per child and passes the socket.

**Rejected.**

- *passt with vhost-user.* It is faster, but needs guest memory that is shared with another process.
  That rules out private memory (0028), and with it lazy restore and copy-on-write forks.
- *pasta, with a tap device in a user namespace.* Some distributions block unprivileged user
  namespaces, and frames would take one more hop.
- *A network stack of our own, or slirp.* passt is maintained, sandboxes itself and is packaged by
  every large distribution.

**Known limits.**

- passt has to be installed, in a version from February 2024 or later. In a jail, passt
  has to run already ([0144](0144-connection-to-a-running-passt.md)).
- Only IPv4 is supported.
- `reach` treats connections to published ports as connections from the host if they come from the
  host itself. Replies to other clients leave the VM only if `reach` lists their addresses.
- If passt crashes, the guest has no network until the VM starts again. The version in Debian 13
  (May 2025) crashed once in about 20 throughput runs, with a segmentation fault.
- The throughput depends on the version of passt, and transfers can stall. Decision
  [0149](0149-socket-buffers-for-passt.md) has the causes, later measurements, and what Kiln does.
  - *From the guest*, both versions below stalled in every run. A capture of one stall with the
    version of January 2026 contains every frame that the guest sent, followed by pauses of 0.2 s
    and 0.4 s until the guest retransmitted. The likely cause is data for which the host's send
    buffer had no room, since passt does not keep such data.
  - *To the guest*, the version of May 2025 stalled in four of seven runs, and the one of January
    2026 in none of seven. Upstream fixed the handling of a closed receive window in September 2025,
    which is the likely cause. No capture confirms this.

**Measurements** by a script on an Intel Pentium J5040 server, with the server in another network
namespace:

| | Automatic | passt, January 2026 | passt, May 2025 (Debian 13) |
|---|---|---|---|
| From the guest, without the stalls | 12.5 Gbit/s | 4.9 Gbit/s | up to 5.3 Gbit/s, with stalls |
| From the guest, over 1 s | 12.5 Gbit/s | 1.8 Gbit/s, one stall of 0.6 s | 0.7 to 1.5 Gbit/s, one or more stalls |
| To the guest, over 1 s | 12.2 Gbit/s | 3.7 Gbit/s | 2.2 Gbit/s; two of three runs stalled |
| `kiln run` with a guest that exits at once | 453 ms | not measured | 401 ms |

The throughput rows are from 3 runs each and the last row is the median of 8, compared with 372 ms
without a network.

Tap networks are not measurably slower than before this decision. An
interleaved benchmark on the J5040 server with 50 samples for each build gave these differences of
the medians, with 95% intervals:

| Metric | Before | With this change | Difference |
|---|---|---|---|
| TCP, guest to host | 13.46 Gbit/s | 13.47 Gbit/s | -0.05 to +0.09 Gbit/s |
| TCP, host to guest | 22.75 Gbit/s | 22.45 Gbit/s | -0.90 to +0.17 Gbit/s |
| TCP request and response | 57.77 µs | 57.98 µs | -0.02 to +0.47 µs |

**Proof.** Guests of unprivileged users reach other hosts and answer on published ports, including
after a restart. Tests cover DNS over the loopback resolver, `reach`, restores, forks, a port in
use, and a passt process that is killed. A property test splits the stream at arbitrary offsets, and
a fuzz target acts as both the guest and passt.
