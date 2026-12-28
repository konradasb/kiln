# Roadmap

This page lists the planned features of Kiln. The plan has no dates: a feature is released when it
is complete and tested. The [feature comparison](FEATURES.md) gives the state of each feature.

## Planned features

- **[PCI passthrough](pci-passthrough.md) of GPUs.** The guest has addresses for their large BARs.
  No GPU has been tested: see [issue 11](https://github.com/konradasb/kiln/issues/11).
- **Windows guests.** The Hyper-V interface that Windows requires exists (`cpu.hyper_v`). Windows
  itself has not been tested: see [issue 12](https://github.com/konradasb/kiln/issues/12).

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

- confidential VMs with SEV-SNP: [issue 13](https://github.com/konradasb/kiln/issues/13)
- a virtual TPM: [issue 14](https://github.com/konradasb/kiln/issues/14)
- NUMA topologies for guests: [issue 15](https://github.com/konradasb/kiln/issues/15)
- virtio-gpu and a graphical console: [issue 16](https://github.com/konradasb/kiln/issues/16)
- live migration with local disks: [issue 17](https://github.com/konradasb/kiln/issues/17)
- macOS as a host: [issue 18](https://github.com/konradasb/kiln/issues/18)

All of them are marked as "deferred" in the [feature comparison](FEATURES.md), or as "on request" in
the [README](../README.md#compared-with-firecracker-and-cloud-hypervisor).

If you need one of them, describe in its issue what you want to run: this decides the order of the
work. For a feature without an issue, [open a feature
request](https://github.com/konradasb/kiln/issues/new/choose).
