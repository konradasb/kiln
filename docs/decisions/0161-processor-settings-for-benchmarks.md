# 0161: Constant clock rate and separate cores for benchmarks on servers

**Context.** A server processor changes its clock rate with the load and the temperature, and has
several threads per core. Both add noise to a comparison. The lab host has four cores without SMT,
and keeps the governor `schedutil`, because it runs other services all day. The AWS hosts
([0159](0159-test-environments.md)) have 64 or 96 CPUs and no other purpose. Firecracker's
performance tests set the governor `performance`, disable turbo on Intel processors, disable the
idle state C6 on Granite Rapids, and use the CPUs and the memory of one NUMA node
(`apply_performance_tweaks` in `tools/devtool`).

**Choice.**

1. **`kiln-bench --constant-clock`** sets the governor `performance`, disables turbo, and sets the
   minimum rate of `intel_pstate` to 100%. It changes only settings that the host has, and restores
   them at the end. `cargo xtask bench` uses the option on AWS hosts.
2. **The report contains the clock settings**, also without the option.
3. **CPUs that share a core are an error**, and so are CPUs of different NUMA nodes. The other
   threads of the selected cores stay online and idle.
4. **No setting for memory.** Linux allocates memory in the node of the CPU that uses it first, and
   the VMMs run only on CPUs of one node.
5. **Idle states stay enabled.** They affect all VMMs of an interleaved series alike, and an
   operator leaves them enabled as well. None of the hosts has a Granite Rapids processor.

**Rejected.**

- *SMT disabled for the whole host.* It would change the host more than necessary: an idle thread
  does not slow down the other thread of its core.
- *The same settings on the lab host.* Its energy use would increase during each series, and its
  published series would no longer be comparable.

**Consequence.** Absolute results of the AWS hosts are lower than with turbo. Comparisons between
VMMs on the same host are more precise.
