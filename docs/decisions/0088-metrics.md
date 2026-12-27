# 0088: Metrics

**Context.** Operators who run many VMs monitor them, mostly with Prometheus. Firecracker writes a
JSON document to a file or a FIFO, every minute or on request, so it needs an adapter program to
feed Prometheus. Cloud Hypervisor returns its device counters as JSON. Kiln exposed only the balloon
statistics.

**Choice.**

- **`GET /v1/metrics` returns the Prometheus text format.** All server monitoring tools read it.
  There is no second format and nothing to enable.
- **Each device keeps its own counters, with a single writer.** Only one thread serves a device at a
  time, so a counter update is a load and a store that no other processor waits for, not a locked
  instruction. Reading the counters requires no request to the device threads.
- **The guest is queried only for what it alone knows:** its memory usage, and only if it has a
  balloon.
- **Rate limiting is counted as the time a queue was stalled, not the number of stalls.** A queue
  that is constantly at its limit may pause once or a thousand times per second, depending on its
  request sizes, and both mean the same.
- **`kiln metrics` merges the metrics of a user's VMs into one document.** Each VM has its own
  process and socket, and there is no daemon. All samples of a metric must be grouped together, so
  the per-VM documents cannot simply be concatenated.
- **Every metric carries its VM's name as a label.** Without it, the documents could not be merged
  at all.
- **Counters start at zero after a restore and in a forked clone.** They are per process, as
  Prometheus expects. Otherwise, the activity of one VM would be counted again for each of its
  clones.
- **CPU time comes from the thread clocks,** which require no file. A confined process cannot open
  any.

**Rejected.**

- *The host memory that a VM uses.* This is reported in `/proc` files, which a confined process
  cannot open. A forked clone could not even be handed one opened in advance. The cgroup provides
  the figure, and more accurately: pages shared between VMs are counted once.
- *VM exits by reason.* They are of use to Kiln developers, and KVM already provides them.
  [0187](0187-kvm-statistics-as-metrics.md) reverses this choice.
- *A port for Prometheus.* `kiln expose` provides one, with certificates.
- *A library for the format.* The implementation is two hundred lines, including tests.

**Cost.** Measured on an Intel Pentium J5040 server against the preceding commit, with interleaved
runs. Median guest-to-host TCP throughput was 13.43 Gbit/s before and 13.44 Gbit/s after (30 runs of
each), and no other network result showed a distinguishable difference. For disks (15 runs of each),
no difference exceeded the noise. The disk noise is large: random reads at queue depth 32 vary by a
third from run to run, so a small cost would not be detectable.
