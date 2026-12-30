# kiln-bench

Benchmarks of Kiln, Firecracker and Cloud Hypervisor on one host.

**Used by** `cargo xtask bench`, which copies this program to a lab host and runs it there · **Works
on** Linux with KVM on x86-64 and aarch64, as root · **No `unsafe`**

## The problem

Kiln claims to be faster than two established VMMs. Such a claim is easy to get wrong, because the
differences are often smaller than the noise:

- Kiln boots the same guest in 114 to 132 ms in a series of 30 runs, and Firecracker in 117 to 130
  ms.
- Other programs on the host use the CPU and the disk at times.
- The first run is slower, because the files are not in memory yet.

An average of five runs of one VMM, followed by five runs of another, can show a difference that
does not exist. This program measures all VMMs in the same way, alternates between them, and
calculates how certain the result is.

## Background: medians and intervals

Latencies are not distributed symmetrically. Most runs take about the same time, and a few take much
longer. A single slow run changes the average, but not the **median**, which is the middle value of
the sorted samples.

The median of 30 runs is an estimate. A **95% confidence interval** is the range that contains the
true median in 95 of 100 series. For 30 samples, it extends from the 10th to the 21st of the sorted
samples. This follows from the binomial distribution alone, so it is valid for latencies of any
distribution.

One VMM is better than another only if the two intervals do not overlap. Otherwise the report shows
no winner.

## How it works

```mermaid
flowchart LR
    wait["wait until the<br>host is idle"] --> warm["one round,<br>discarded"]
    warm --> round
    subgraph round["30 rounds"]
        kiln["Kiln"] --> firecracker["Firecracker"] --> ch["Cloud Hypervisor"]
    end
    round --> report["report.md<br>results.json"]
```

**Alternation.** Each round runs every VMM once. If the host becomes slower during a series, all
three VMMs are affected equally.

**Separate CPUs.** The VMMs run on CPUs 2 and 3, and the harness on CPU 1. The harness therefore
does not take CPU time from the VMM that it measures.

The program refuses CPUs that share a core or belong to different NUMA nodes. Linux allocates memory
in the node of the CPU that uses it first, so the memory of the VMMs is always local.

**A constant clock rate.** With `--constant-clock`, all CPUs of the host use the highest rate that
they can sustain. Turbo rates depend on the temperature and on the load of the other cores, and add
noise. `cargo xtask bench` sets this option on AWS hosts, but not on a permanent host, where it
would increase the energy use. The report contains the clock settings of the run, and the previous
settings return at the end. A Graviton has none of these settings.

**The same guest.** All VMMs boot the same kernel with the same command line and the same root file
system. The command line consists of Firecracker's defaults and `pci=noearly`, which omits exits in
every VMM. The init of the guest is [`kiln-test-guest`](../kiln-test-guest). It writes a marker to
the console as its first action, and then runs commands that the harness sends over vsock.

**The fastest configuration.** Each VMM uses the configuration that its documentation recommends for
production, with its seccomp filters. Where a faster option exists, such as PCI devices in
Firecracker for disks and networks, the benchmark uses it. Cloud Hypervisor serves shared
directories with `virtiofsd` 1.15.0. There is no release of `virtiofsd` for aarch64, so only Kiln is
measured there.

**Observation from outside.** The measurements do not depend on what a VMM reports about itself:

| Quantity | Source |
|---|---|
| startup time | events of the host kernel: the `exec` of the VMM and the first VM entry |
| boot time | the marker on the console |
| pause of the guest | pings over vsock, and the longest time between two answers |
| pause of a migrated guest | events of the host kernel: the last return of the source's vCPU and the first VM entry at the destination |
| memory overhead | `/proc/PID/smaps` of the VMM process |
| memory of many VMs | a control group, which includes the kernel memory |

The [benchmark page](../../docs/BENCHMARKS.md) contains the current results, and [decision
0006](../../docs/decisions/0006-how-benchmarks-compare-vmms.md) the exact definition of every
metric.

## Usage

```bash
cargo xtask bench                                          # the default metrics, 30 runs
cargo xtask bench -- --runs 10 --metrics cold-boot,startup # two metrics, 10 runs
cargo xtask bench -- --vmms kiln --metrics block           # a single VMM
cargo xtask bench --on aws-arm -- --metrics network        # another host
```

The results are in `.lab/results/lab/benchmarks`: `report.md` is a readable summary, and
`results.json` contains every sample. Four metrics are not measured by default:

- `large-snapshot` writes about 250 GB in 30 runs.
- `clone-density` starts 6,000 VMs.
- `fleet` starts 93,000 VMs, with 1,000 at once, and `jailed-restore` restores up to 500 VMs at
  once. Both need at least 16 CPUs for the VMMs and 64 GiB of memory:

  ```bash
  cargo xtask bench --on aws-intel -- --metrics jailed-restore,fleet \
    --harness-cpus 1-8 --vmm-cpus 9-47
  ```

## How it fails

- **The host is busy.** The program waits until other work uses at most 15% of the CPU time, and
  gives up after a time limit. The report contains the load before and after each metric.
- **A guest does not boot.** The metric has no results, and the error contains the last lines of the
  console. The program measures the other metrics, and then ends with a failure.
- **The host disappears.** The program writes all results so far after each metric.
- **The harness is interrupted.** VMM processes, network namespaces, control groups and files belong
  to values in the program that remove them on drop. A signal such as the `SIGINT` of Ctrl-C ends
  the harness without this cleanup. They then have to be removed by hand, and the clock settings
  remain changed.

A result is only valid for the host that it was measured on. A different processor can change the
order of the VMMs.

## Compared with Firecracker and Cloud Hypervisor

Both projects have performance tests of their own VMM, which detect regressions.

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Location | `crates/kiln-bench` | `tests/integration_tests/performance` | `performance-metrics` |
| Purpose | comparison of three VMMs | comparison of two revisions | regression tests |
| Language | Rust | Python | Rust |

## Code map

| File | Contents |
|---|---|
| `metric.rs` | the list of metrics |
| `series.rs`, `statistics.rs`, `report.rs` | interleaved runs, medians and intervals, and the report |
| `vmm.rs`, `guest.rs` | the command line of each VMM, and the launcher |
| `control.rs`, `control/snapshots.rs`, `control/clones.rs`, `control/migrations.rs`, `http.rs`, `vsock.rs` | the APIs of the VMMs, and commands in the guest |
| `boot.rs`, `startup.rs`, `launch_rate.rs` | metrics for the start of a VM |
| `fleet.rs`, `jailed_restore.rs`, `jails.rs` | metrics for the start of many VMs |
| `api_latency.rs`, `snapshot.rs`, `snapshot_pause.rs`, `migration.rs` | metrics for operations on a VM |
| `live_fork.rs`, `fork_request.rs`, `forkable_parent.rs`, `fork_children.rs` | metrics for forks |
| `overhead.rs`, `density.rs`, `restored_density.rs`, `clone_density.rs`, `snapshot_clones.rs` | metrics for memory |
| `network.rs`, `block.rs`, `share.rs`, `fio.rs`, `memory_file.rs` | metrics for devices |
| `process_memory.rs`, `memory_group.rs`, `trace.rs` | sources of the measurements |
| `processors.rs` | the clock rate, cores and NUMA nodes of the selected CPUs |
| `affinity.rs`, `open_files.rs`, `host.rs`, `network_namespace.rs`, `scoped_process.rs`, `scratch.rs` | CPUs, load, isolation and cleanup |

## Tests

```bash
cargo test -p kiln-bench
```

The unit tests cover the statistics, the order of the runs, and the parsers for all sources. Four
tests require root on a lab host.

## Decisions

- [0006](../../docs/decisions/0006-how-benchmarks-compare-vmms.md): benchmark methodology
- [0161](../../docs/decisions/0161-processor-settings-for-benchmarks.md): clock rate, cores and NUMA
  nodes
