# 0187: KVM statistics as metrics

**Context.** KVM counts the exits, the page faults and the halts of each vCPU. The counters explain
why a guest is slow, but an operator could read them only as root in `debugfs`, for all vCPUs
together. Neither Firecracker (issue 6288) nor Cloud Hypervisor exports them. Decision
[0088](0088-metrics.md) had rejected them. The user has requested them.

**Choice.**

- **Always on, as part of `GET /v1/metrics`.** Linux provides the counters of a vCPU in a file since
  version 5.14 (`KVM_GET_STATS_FD`). A read does not interrupt the vCPU.
- **The file is opened when the vCPU is created.** KVM accepts the request only while the vCPU is
  not running. The request takes 5 µs for each vCPU on an Intel Pentium J5040 (median of 300
  requests), compared with 394 µs for the creation of the vCPU.
- **One metric with the names of KVM as labels.** `kiln_vcpu_kvm_events_total` has the label
  `event`. The names differ between processors and kernel versions, so Kiln promises only the name
  of the metric.
- **A histogram for halts.** KVM has 32 buckets, whose limits are powers of two. Kiln merges them
  into 12, from 1 µs to 1 s, because each bucket is a line for each vCPU and phase.
- **Omitted:** current states and maximum values, such as `guest_mode`, and the counters of the
  whole VM.
