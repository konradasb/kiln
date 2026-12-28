# Roadmap

This page lists the planned features of Kiln. The plan has no dates: a feature is released when it
is complete and tested. The [feature comparison](FEATURES.md) gives the state of each feature.

## Planned features

- **[PCI passthrough](pci-passthrough.md) of GPUs.** The guest has addresses for their large BARs.
  No GPU has been tested. ISSUE(GPU passthrough)
- **Windows guests.** The Hyper-V interface that Windows requires exists (`cpu.hyper_v`). Windows
  itself has not been tested. ISSUE(Windows guests)

A comment on an issue is welcome, above all with the hardware, the software and the workload that
you want to use.

## Assurance

- An audit of all `unsafe` code and of the system call filters.
- Proofs that ranges of guest memory stay in bounds.
- At least 24 CPU-hours of fuzzing for each target, without open findings.
- A test of 72 hours that creates, forks, saves, restores and migrates VMs, without leaks of memory,
  threads, files or network devices.

## Features on request

Some features are not planned, because no user has needed them yet. Examples are:

- confidential VMs with SEV-SNP: ISSUE(Confidential VMs with SEV-SNP)
- a virtual TPM: ISSUE(vTPM)
- NUMA topologies for guests: ISSUE(NUMA topologies for guests)
- virtio-gpu and a graphical console: ISSUE(virtio-gpu and a graphical console)
- live migration with local disks: ISSUE(Live migration with local disks)
- macOS as a host: ISSUE(macOS as a host)

All of them are marked as "deferred" in the [feature comparison](FEATURES.md), or as "on request" in
the [README](../README.md#compared-with-firecracker-and-cloud-hypervisor).

If you need one of them, describe in its issue what you want to run: this decides the order of the
work. For a feature without an issue, [open a feature
request](https://github.com/konradasb/kiln/issues/new/choose).
