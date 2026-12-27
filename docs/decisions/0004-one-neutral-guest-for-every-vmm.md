# 0004: A neutral guest for all VMMs

**Context.** Benchmarks must compare VMMs, not guests. Firecracker has its own boot timer device and
Cloud Hypervisor its own debug port, and neither works on the other.

**Choice.**

- `kiln-test-guest` is the init of the only root filesystem used. It writes `KILN-GUEST-BOOTED` to
  the serial console before it does anything else, and the harness timestamps it on the host.
- It then serves shell commands on vsock port 1024, through the `CONNECT` handshake that both
  projects' Unix sockets use.
- It measures request/response latency itself, with one-byte exchanges like netperf's `TCP_RR`,
  because Alpine packages neither netperf nor sockperf.

**Why.** Every VMM runs the same kernel, filesystem and workload. The serial console costs a few
dozen VM exits, the same number for each VMM.
