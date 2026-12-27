# 0006: Benchmark methodology for VMM comparison

**Context.** Kiln must beat both other VMMs with 95% confidence, on a host that also runs other
workloads.

**Choice.**

- `kiln-bench` runs on the lab host itself, so no measurement crosses the network.
  `cargo xtask bench` prepares the host and runs it.
- Runs are interleaved. They are preceded by one discarded warm-up round, which fills the page cache
  equally for every VMM.
- The harness is pinned to CPU 1 and the VMMs to CPUs 2 and 3. CPU 0 is left to the host's other
  workloads.
- A run starts only when other workloads use at most 15% of the CPUs. The report states their CPU
  usage before and after.
- Results are medians with a 95% interval between two order statistics. One VMM beats another only
  if their intervals do not overlap.
- Each VMM runs with its default seccomp filters and takes a complete configuration from its command
  line or a file. All boot the same kernel with the same arguments: Firecracker's defaults plus a
  console.
- Kiln runs as a user would run it: `kiln run` for a boot, and `kiln serve` with its API for
  everything else. It is omitted from metrics for features that it does not yet have.
- A snapshot counts as created once its files are synced to disk. The harness syncs them for every
  VMM, since Cloud Hypervisor leaves that to its caller. The API call latency is also reported on
  its own.
- A restore is timed from the request to an already running VMM, with the snapshot in the page
  cache. Each VMM maps the snapshot copy-on-write, its fastest mode: `File` for Firecracker,
  `CopyOnWrite` for Cloud Hypervisor. Before the timed restore, each VMM restores the snapshot once,
  untimed. Kiln records the guest's working set during that restore (0070), which its users also
  have to request. The other VMMs have no equivalent.
- The guest is idle for one second before each snapshot that is restored
  ([0180](0180-idle-guests-before-benchmark-snapshots.md)).
- An incremental snapshot is taken of a guest that has been running idle for one second since the
  preceding full snapshot. Firecracker offers incremental snapshots as a preview, with `Diff`. Cloud
  Hypervisor has none.
- The guest's pause for a snapshot is measured from outside, as the longest time between two answers
  on vsock. The harness pings the guest without a break, from before the snapshot until the VMM has
  completed it and the guest runs. Firecracker and Cloud Hypervisor save only a paused guest, so the
  harness pauses and resumes it. It resumes Cloud Hypervisor's guest before the files are synced.
  The guest has written 200 MiB of random data to its memory, because Kiln does not write zeros.
- Snapshots of a 4 GiB guest write about 250 GB for 30 runs of two VMMs, so they are measured only
  on request, at night.
- Density is the number of idle 128 MiB guests that fit in 1 GiB, as accounted by a control group,
  so it includes the kernel memory used for each guest. The guest that exceeds the budget counts as
  the fraction of it that fits.
- Concurrent launch starts 16 guests of 128 MiB at once on the two VMM CPUs.
- A fleet is 1,000 guests of 512 MiB from one snapshot, with 100 threads of the harness that each
  start one guest after another. The time runs from the start of the first VMM until the last guest
  has answered. The latency of a guest includes the start of its VMM. The memory for each guest is
  the decrease of the available memory of the host, which does not count the page cache of the
  snapshot. The VMMs run without a jail and without a network card, and may use 39 CPUs instead of
  two. The metric starts 93,000 VMs in 30 runs and needs a large host, so it is measured only on
  request.
- A restore in jails measures only Kiln, with 1, 10, 100 and 500 guests at once. Each guest has its
  own user, network namespace, tap device and control group. All jails start first. The restores
  then begin at the same time, each from a thread of its own. The namespaces and tap devices exist
  before the first run, because a host would prepare them before a request as well.
- Restored guest memory is measured with ten 512 MiB guests restored from one snapshot, each of
  which has answered once and then been idle for three seconds. The total, as accounted by a control
  group, is divided by ten. The snapshot is already in the page cache and is not counted, since only
  one copy of it exists.
- Clone density is measured with 50 clones of an idle guest with 1 GiB: restored from a snapshot by
  every VMM, and forked from a running VM by Kiln. The guest is idle for one second before the
  snapshot. Its kernel otherwise has work pending, which every clone would do again. Every clone has
  answered once and then been idle for three seconds. Projects publish such figures with different
  definitions of memory, so the metric reports four of them. The total RSS counts a shared page once
  for each process, and so says little about the cost of a clone. The total PSS counts a shared page
  once. The private memory is the part that no other process maps. The total host memory, from a
  control group, includes kernel memory and is the figure to compare. It excludes the page cache of
  the snapshot, and the memory of the parent of a fork. The metric starts 6,000 VMs in 30 runs, so
  it is measured only on request.
- A live fork is timed as a user experiences it: from the start of `kiln fork` to the last clone's
  first guest entry, as recorded by the host kernel, and also until the guests answer on vsock. The
  parent has used 200 MiB of its 512 and has never been forked before. Only Kiln has live fork.
- A fork is also timed from the API request, without the command. The harness holds the files of the
  child ready, and the parent has been idle for 100 ms, as a VM that waits for work. A second metric
  resumes a paused child after the same time ([0108](0108-fork-latency.md)).
- A clone's private memory is what it has written, as accounted by `smaps`. Guest memory and Kiln's
  own memory are reported separately. The clone's page tables, which a fork copies, are a third
  figure. Pages of the program binary are attributed to no clone, as they are the host's page cache
  of a file. To ensure that nothing is missed, a control group accounts for everything that the host
  needs for ten more VMs, including kernel memory.
- The disk for the block tests is a file in host memory, because the host's SSD would limit every
  VMM alike. Each VMM uses its default I/O engine. Compared with its default, Firecracker's `Async`
  engine performs half as many operations at a queue depth of 1, and the same number at 32. It reads
  1 MiB blocks 18% faster and writes them more slowly (4 runs, 23 December 2026).
- The tests of shared directories use the same workloads on a file in host memory. Kiln has a file
  server of its own. Cloud Hypervisor uses `virtiofsd` 1.15.0 with its default cache policy,
  on the same CPUs as the VMM, and with shared guest memory, which it requires. `virtiofsd`
  runs with `--sandbox chroot`, because a killed server would leave the additional process of the
  default sandbox behind. Firecracker has no shared directories.
- In the disk and network tests, Firecracker runs with `--enable-pci`. This is not the default, but
  the Firecracker guide recommends it for these workloads, and it makes a large difference: 34,000
  operations instead of 18,000 at a queue depth of 1. The first series of 21 December ran without
  it. For all other metrics, Firecracker uses its default. With PCI, its boot API call takes 24 ms
  instead of 20, and its restored guests answer no sooner (30 runs, 23 December 2026).
- The network tests run between a guest and its host, over a tap device in a network namespace that
  exists only for the duration of the tests. Cloud Hypervisor's offloads are explicitly enabled,
  since Firecracker always offers them.
- The host sends to the guest without copying its data (`iperf3 --zerocopy`). A sender with copies
  limited all VMMs to about 22 Gbit/s on the lab host
  ([0133](0133-early-return-of-receive-buffers.md)).

**Why.** Latency distributions are skewed and have outliers. An interval based on order statistics
assumes nothing about the distribution, needs no random numbers and always gives the same result for
the same samples, which `results.json` keeps.

**Known pattern.** About one Cloud Hypervisor boot in four takes 13 to 20 ms longer. The effect is
real and not caused by the harness. Cloud Hypervisor guests see a performance monitoring unit and
probe it (MSR `0x1c9`), for which KVM creates a perf event. If the host has had no perf event for a
second, Linux must first re-enable perf, and waits 17 ms to do so. The median is barely affected,
since three boots in four do not incur the delay. Boots within a second of each other share the
cost, so its frequency depends on the other VMMs in the series.
