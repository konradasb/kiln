# 0133: Early return of receive buffers

**Context.** In the benchmark series of 24 December 2026, Kiln and Firecracker received at the same
rate: 22.35 and 22.18 Gbit/s. The limit was the sender. `iperf3` had one CPU of the lab host, and
that CPU was 98 to 100 % busy with vhost-net, while a CPU of the VM was idle for up to 22 % of the
time. With a sender that does not copy its data (`iperf3 --zerocopy`), the rates differed: 26.1
Gbit/s for Kiln, 28.7 for Firecracker 1.19.0 and 32.7 for Kiln with vhost-net (medians of 4 runs).

A pass of the receive queue handles up to 64 frames. A frame of 64 KiB fills 16 or more chains of a
Linux guest, whose queue has 256. Kiln published the chains only at the end of the pass, when the
queue was empty. The guest and Kiln then worked in turns instead of at the same time.

**Choice.**

- **Kiln publishes completed chains during a pass**, as soon as there are 96. The guest handles them
  while Kiln receives further frames. The end of a pass publishes the rest, as before, so a single
  frame is not delayed.
- **The benchmark uses the sender without copies** for the direction from the host to the guest. The
  metric has a new name, because its results are not comparable with earlier ones.
- **A second metric measures the network with vhost-net**
  ([0132](0132-vhost-net-as-an-option.md)). The other VMMs do not support it, and serve the queues
  themselves.

**Rejected.**

- *Publication after each frame, as in Firecracker.* Small batches are slower in Kiln. The table
  below shows that 16 chains, which is about one large frame, are the slowest variant.
- *Fewer instructions for each chain.* The time for the bookkeeping of the queue seemed to be the
  cause at first. A faster copy of the used elements and fewer checks for written pages changed the
  throughput by less than the variation between runs. They are not part of this change.

**Evidence.** Lab host (Intel Pentium J5040, Linux 6.12), a guest with 1 vCPU and 512 MiB on CPUs 2
and 3, one TCP connection from the host for 3 s without copies at the sender. The variants of each
row ran alternately. The values are medians in Gbit/s:

| Runs | Published after | Throughput |
|---:|---|---|
| 5 | 16, 32 and 64 chains | 22.5, 25.5 and 29.1 |
| 5 | 64, 96 and 128 chains | 29.1, 29.7 and 28.5 |
| 8 | 64 and 96 chains | 28.6 and 29.8 |

The benchmark then measured all three VMMs in 30 interleaved runs. Transfers took 2 s, and the test
of round trips 1 s. Each cell has the median and the 95 % interval
([raw data](../benchmarks/2026-12-25-network-vhost.json)):

| | Kiln | Kiln with vhost-net | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|---:|
| TCP, guest to host, Gbit/s | 13.47<br>13.35 to 13.55 | 16.09<br>15.89 to 16.26 | 13.64<br>13.54 to 13.77 | 11.67<br>11.59 to 11.73 |
| TCP, host to guest, Gbit/s | 29.75<br>29.31 to 30.03 | 34.02<br>33.64 to 34.71 | 28.35<br>27.97 to 28.60 | 22.92<br>22.59 to 23.17 |
| TCP request and response, µs | 58.02<br>57.88 to 58.23 | 46.98<br>46.72 to 47.36 | 58.69<br>58.40 to 58.88 | 66.03<br>65.73 to 66.28 |

- The column with vhost-net comes from a second series, in which Firecracker and Cloud Hypervisor
  had nearly the same results as in the first.
- With vhost-net, Kiln is ahead of both in every row. Without it, Kiln is level with Firecracker in
  the first row, and ahead in the others.

Other transfers are as fast as before (medians of 5 runs, before and after the change):

| | Before | After |
|---|---:|---:|
| TCP request and response | 59.0 µs | 58.1 µs |
| TCP, guest to host | 13.5 Gbit/s | 13.6 Gbit/s |
| 64-byte UDP datagrams, guest to host | 306,000/s | 304,000/s |
| 64-byte UDP datagrams, host to guest | 240,000/s | 242,000/s |

**Costs.** The number is tuned for the queue size and the buffers of Linux guests on one processor.
