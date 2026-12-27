# 0149: Socket buffers for passt

**Context.** Transfers over a userspace network ([0092](0092-userspace-networking.md)) stalled.
There are two causes, both of which lose data or acknowledgements inside passt:

- **Frames for the guest.** passt drops the frames that its socket to Kiln has no room for. For
  dropped data it goes back in the stream. A dropped acknowledgement is not repeated, so an upload
  waits for the retransmission timer of the guest. A download at full speed fills the socket all the
  time, and an upload beside it then transfers nothing. passt enlarges a socket that it has accepted
  itself, but until December 2026 not one that it receives with `--fd`, as from Kiln.
- **Frames from the guest.** passt keeps no copy of data that the socket on the host does not
  accept, so the guest has to send it again. Versions from May 2026 on limit the loss, because they
  wait until the socket is writable and then update the window.

**Choice.**

- **Kiln requests send buffers of 4 MiB for both sockets of the pair.** With `CAP_NET_ADMIN`, it
  uses `SO_SNDBUFFORCE`. Otherwise the kernel limits the size to `net.core.wmem_max`. Even the
  default limit doubles the usable size, because the kernel doubles every requested size.
- **`kiln doctor` reports a passt that is older than May 2026.** The version in Debian 13 writes no
  version to a pipe, so an empty version counts as old.

**Rejected.**

- *A receive buffer of 4 MiB in Kiln*, which is filled after each 32 KiB in either direction. It
  needs no privileges. With the newest passt, it made downloads only 2% faster than the larger
  socket (20 transfers each). It does not help an upload beside a download: when the vCPU, passt and
  the worker share the CPUs, the worker is off the CPU for long enough that the socket fills.
- *A smaller MTU.* Between 1,500 and 65,520 bytes, the upload rate at 1 Gbit/s did not improve
  consistently.
- *A minimum version of passt.* Many distributions still have an older one, and it works.

**Evidence.** Lab host, 25 December 2026: `iperf3` in a guest with 1 vCPU, the server in another
network namespace, all threads of the VM and passt on two CPUs. The results are medians of transfers
of 1 to 2 s.

One direction at a time, to the guest:

| passt | Before | `wmem_max` of 208 KiB |
|---|---:|---:|
| May 2025 (Debian 13) | 1.9 Gbit/s (80 transfers) | 4.5 Gbit/s (84 transfers) |
| December 2026 | 3.4 Gbit/s (20 transfers) | 5.6 Gbit/s (20 transfers) |

Both directions at once, in the last second of a 2 s transfer (3 transfers each):

| passt | Before | With `CAP_NET_ADMIN` |
|---|---|---|
| May 2025 | no data in either direction | 1.2 to 1.3 Gbit/s from the guest, 3.7 to 3.9 Gbit/s to it |
| December 2026 | no data from the guest, 3.7 to 5.0 Gbit/s to it | 1.0 to 1.6 Gbit/s from the guest, 3.4 to 4.5 Gbit/s to it |

From the guest over links with a simulated delay, 6 transfers of 2 s each. The change does not
affect these results, but the version of passt does:

| Link | passt, May 2025 | passt, December 2026 |
|---|---|---|
| 200 Mbit/s, 10 ms round trip | 30 Mbit/s, all stalled for 0.7 to 0.8 s | 190 Mbit/s, no stalls |
| 1 Gbit/s, 1 ms round trip | 180 Mbit/s, all stalled for 0.6 s | 290 Mbit/s, 2 of 6 stalled |
| Same host | 3.0 Gbit/s, all stalled for 0.6 to 1.0 s | 2.4 Gbit/s, all stalled for 0.6 to 1.0 s |

`iperf3` without a VM reaches 954 Mbit/s on the second link.

**Remaining limits.**

- Without `CAP_NET_ADMIN` and with the default `net.core.wmem_max`, an upload still starves beside a
  download that passt can deliver faster than the guest receives it.
- The first upload to a server on the same host stalls with every version. For such connections,
  passt advertises the receive window of the server, even if its own socket has less room. A version
  of passt that always considers this room stalled in 5 of 8 uploads instead of 8 of 8.
- The passt of Debian 13 crashes with a segmentation fault under load. This happened in 2 of 57
  boots before the change, and in 2 of 62 with it.
