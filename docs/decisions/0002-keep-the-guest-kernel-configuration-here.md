# 0002: In-tree guest kernel configuration

**Context.** The configuration of the guest kernel came from another repository, which is not
public. The harness could not download a release from it.

**Choice.** `guest/kernel/` holds the same configuration and kernel version, with a build script
that also produces a bzImage and cross-compiles.

**Why.** Benchmarks must be reproducible from this repository alone, with every VMM booting the same
kernel. The base configurations come from Cloud Hypervisor's kernel and are GPL-2.0, as `NOTICE`
records. No kernel code is linked into Kiln.
