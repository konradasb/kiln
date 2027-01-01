# kiln-metrics

VM metrics in the Prometheus text format.

**Used by** `kiln-api`, `kiln-block`, `kiln-command-line`, `kiln-net`, `kiln-shared-directory`,
`kiln-vsock`, `kiln-pmem` · **Any operating system** · **No `unsafe`**

## The problem

An operator with many VMs needs to know which VM uses the CPU, the disk or the network. Most
monitoring systems read the format of [Prometheus](https://prometheus.io): plain text with one
number per line.

```text
# HELP kiln_disk_operations_total Completed requests of the guest.
# TYPE kiln_disk_operations_total counter
kiln_disk_operations_total{vm="web",disk="disk0",operation="read"} 1042
```

Counting must not slow down the VM, although every request to a device updates a counter. With this
crate, the median network throughput of a guest was 13.44 Gbit/s, and 13.43 Gbit/s before the
introduction of metrics (30 runs each on an Intel Pentium J5040).

## Background: why a counter can be expensive

If two threads can update the same number at the same time, the CPU needs a *locked* instruction. It
costs much more than a normal addition, because it waits for exclusive access to the memory.

In Kiln, only one thread at a time serves a device. If each device has its own counters, a normal
load and store is sufficient. Other threads can still read the number at any time.

## How it works

```mermaid
flowchart LR
    device["device thread"] -->|adds| counter["Counter in<br>shared memory"]
    request["GET /v1/metrics"] -->|reads| counter
    request --> document["Exposition<br>(text document)"]
    document -->|"one per VM"| merge["merge"]
    merge --> output["kiln metrics"]
```

- **`Counter`** only increases. **`Gauge`** can also decrease. **`TrafficCounter`** counts items and
  their total size, for example network frames.
- **`Exposition`** writes the text format: counters, gauges and histograms. It escapes label values,
  so the ID of a disk cannot break the document.
- **`merge`** combines the documents of several VMs. The format requires that all samples of a
  metric are together, so the documents cannot be concatenated. A guest may have compromised the
  process that wrote a document. `merge` therefore leaves out invalid lines and samples of other
  VMs, which could make Prometheus refuse the metrics of all VMs. The types and descriptions come
  from a list in this crate, so that no VM determines them for the others.

Reading metrics does not involve the device threads. A slow monitoring system therefore has no
effect on a VM.

## How it fails

- **A counter overflows** after 2^64. It starts at zero again, which Prometheus treats as a reset.
- **Two threads update one counter at the same time,** contrary to the design. An update can be
  lost. Nothing else happens.
- **Documents of different Kiln versions are merged.** A metric that is not in the list has the first
  description. If the documents disagree on its type, the metric becomes `untyped`, and keeps the
  samples of all documents.
- **A document declares another type for a metric in the list.** Its samples of this metric are left
  out, without a message.
- **A document contains invalid lines, or more than 65,536 samples of one VM.** The invalid lines and
  the further samples are left out, without a message.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Format | Prometheus text | JSON | JSON |
| Access | API, `kiln metrics` | written to a file or pipe | API |
| Prometheus | directly | with an adapter | with an adapter |

## Code map

| File | Contents |
|---|---|
| `counter.rs` | counters and gauges |
| `exposition.rs` | the writer for the text format |
| `merging.rs` | merging of several documents |
| `merging/known.rs` | the list of metrics with their types and descriptions |
| `merging/line.rs` | validation of their lines |

The metrics themselves are counted by the devices, and collected in `kiln-command-line`.
[docs/metrics.md](../../docs/metrics.md) lists all of them.

## Tests

```bash
cargo test -p kiln-metrics
```

The tests cover the format, label values with special characters, and merging,
also with documents of a hostile process.

## Design decisions

- [0088](../../docs/decisions/0088-metrics.md): the format, the counters, and their measured cost
- [0195](../../docs/decisions/0195-stop-reasons-as-metrics.md): stop reasons, and VMs whose process was
  killed
- [0290](../../docs/decisions/0290-types-of-merged-metrics.md): types and descriptions in the merged
  document, and the limits of a VM
