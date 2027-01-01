# 0290: Types of merged metrics

**Context.** `kiln metrics` merges the metrics of all VMs into one document, with one type and one
description for each metric ([0088](0088-metrics.md)). Both came from the documents of the VMs. If
one VM declared another type, the metric became `untyped` for all VMs. Programs that read the type
then no longer know that the metric is a counter.

The VMs of a host can have different versions of Kiln, older or newer than the program that merges
their metrics.

**Choice.**

- **`kiln-metrics` has a list of all metrics with their types and descriptions.** The merged
  document contains these, whatever the VMs declare. Tests compare the list with the documentation
  and with the metrics of a VM.
- **Samples of a VM that declares another type for a listed metric are left out.** The type of a
  metric never changes between versions. A new meaning needs a new name.
- **Metrics that are not in the list stay in the output.** They come from a newer version of Kiln.
  The first description is used, and a metric with several types is `untyped`, as before.
- **A VM has at most 65,536 samples, and each line has at most 1,024 bytes.** A VM with 255 vCPUs has
  about 23,000 samples. A monitoring system stores a time series for each sample, so one VM must not
  have any number of them. The limit does not apply to the answer of a gateway, which contains
  several VMs.

**Rejected.**

- *The type that most VMs declare.* It depends on which VMs run.
- *Only listed metrics.* After a downgrade of Kiln, the new metrics of VMs that still run would be
  missing.

**Consequences.** A new metric needs an entry in the list. Without it, a test fails.
