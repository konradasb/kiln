# 0169: Fewer exits during a Linux boot

**Context.** On an AWS server with AMD EPYC 9R45 (Zen 5), a cold boot took 68.7 ms with Kiln and
66.4 ms with Firecracker, although Kiln starts the VMM 4.5 ms sooner. Traces of both boots showed
almost the same time in the guest (56.7 and 55.3 ms). Outside the guest, Kiln spent 15.9 ms and
Firecracker 9.0 ms. Linux 6.12 on this host flushes the branch predictor before every exit to user
space, as the mitigation of VMSCAPE. Such an exit took 10 to 16 µs in the trace. Until the init,
Kiln had 1,005 of them, and Firecracker 394:

- **221 accesses to the I/O ports of the PCI configuration mechanism 1.** Kiln does not have these
  ports ([0029](0029-configuration-spaces-as-memory.md)). Linux nevertheless scans the bus through
  them for chipsets with errata.
- **About 150 accesses to the serial port, for the message "RDSEED32 is broken".** The message is
  false. KVM shows guests a default microcode revision, for which Linux assumes the errata of the
  first microcode. The guest thereby also loses `RDSEED`, which the host has.
- **The first read of each configuration page.** With `kiln run`, this read added the page to the
  memory slots, which took 0.57 ms for four functions.

**Choice.**

- **The default kernel command line contains `pci=noearly` on x86-64.** It omits the scan through
  the ports.
- **A new vCPU has the microcode revision of the host.** KVM reports the value for this purpose. A
  restored guest keeps the revision that it has read during its boot. With a CPU profile of a
  different processor model, KVM's default value remains, because the revisions of two models are
  not comparable.
- **A VM that boots has all configuration pages before its first vCPU runs.** A restored or forked
  VM still maps a page on the first read ([0108](0108-fork-latency.md)).

The benchmarks pass `pci=noearly` to all three VMMs. Firecracker adds `pci=off` itself if its
devices are not on a PCI bus.

**Measured.** Time from `exec` to the first output of the init, medians with 95% intervals of
interleaved runs, 1 vCPU and 512 MiB:

| | Before | `pci=noearly` | All changes | Firecracker 1.19.0 |
|---|---:|---:|---:|---:|
| AMD EPYC 9R45, 79 runs | 72.42 ms (72.35 to 72.49) | 70.98 ms (70.87 to 71.03) | not measured in this series | 70.30 ms (70.25 to 70.37) |
| Intel Pentium J5040, 115 runs | 114.89 ms (114.46 to 115.23) | 114.56 ms (114.30 to 115.01) | 114.28 ms (114.07 to 114.51) | 123.30 ms (122.93 to 123.65), with PCI |

The published series on the AMD host has all changes and 30 runs of each VMM. Cold boot took 63.8 ms
(63.7 to 63.9) with Kiln and 66.1 ms (65.9 to 66.4) with Firecracker. These times are from another
harness, and cannot be compared with those in the table.

**Cost.** A guest can read the microcode revision, and thereby learn whether its host has the latest
update. Linux needs the same value to choose its workarounds.
