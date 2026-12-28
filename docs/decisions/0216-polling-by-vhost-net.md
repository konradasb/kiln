# 0216: Polling by vhost-net

**Context.** In the published benchmarks of Kiln 1.0.0 on AWS Intel, a TCP request and its response
took 27.3 µs with vhost-net, and 24.9 µs with Firecracker, which has no vhost-net. Without
vhost-net, Kiln was faster than both, because its network worker polls the queues after a frame
([0165](0165-queue-polling-for-networks.md)). The kernel thread of vhost-net slept after each frame
instead, so each request woke it twice.

**Choice.** Kiln sets `VHOST_SET_VRING_BUSYLOOP_TIMEOUT` to 20 µs for both queues. After each event,
the kernel thread then polls the queues and the tap device for up to this time before it sleeps.
Kiln sets the time when it opens the driver, before the process confines itself, so the seccomp
filter does not have to permit the request.

**Rejected.**

- *50 or 100 µs.* The latency is the same as with 20 µs, but the CPU time under light load is
  higher.
- *A field in the VM spec.* No measured workload needs another value.

**Evidence.** Intel Pentium J5040, Linux 6.12, 1 vCPU, 512 MiB. Medians of 8 runs for each time, in
two alternating series with `kiln-bench`:

| Polling time | Request and response, µs | Guest to host, Gbit/s | Host to guest, Gbit/s |
|---:|---:|---:|---:|
| 0 | 48.2 (47.1 to 49.3) | 16.1 | 33.7 |
| 20 µs | 37.0 (36.7 to 37.4) | 15.9 | 34.5 |
| 50 µs | 36.7 (36.4 to 37.3) | 16.1 | 33.6 |
| 100 µs | 36.9 (36.4 to 38.0) | 16.0 | 33.7 |

The ranges of the TCP throughput overlap for all times. The next table shows the CPU time of the
kernel thread while the host sends ICMP echo requests to the guest, in one run of 2 s each:

| Echo requests per second | No polling | 20 µs | 50 µs |
|---:|---:|---:|---:|
| 60 | 0 ms/s | 5 ms/s | 10 ms/s |
| 1,000 | 20 ms/s | 60 ms/s | 115 ms/s |
| as many as possible | 22,700/s, 315 ms/s | 35,400/s, 985 ms/s | 34,500/s, 965 ms/s |

With 20 µs, a guest sends 351,000 datagrams of 64 bytes per second (333,000 to 367,000), and 284,000
without vhost-net. It receives 174,000 (157,000 to 175,000), and 237,000 without vhost-net. These
are medians of 5 runs of 1 s with `iperf3`.

On AWS Intel, a request and its response took 17.82 µs (17.75 to 17.88) with vhost-net and polling,
and 24.95 µs (24.83 to 25.07) with Firecracker. These are medians of 30 interleaved runs with 95%
intervals.

**Consequences.**

- A guest that exchanges small messages without a pause occupies up to one host CPU with the kernel
  thread, in addition to the CPU of the vCPU.
- If the vCPU and the kernel thread share one CPU, polling delays the vCPU. The time of an echo
  request without a pause rose from 36 to 54 µs.
- An idle card takes no CPU time, because the kernel thread polls only after an event.
