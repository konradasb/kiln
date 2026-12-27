# Roadmap

This page lists the planned features of Kiln. The plan has no dates: a feature is released when it
is complete and tested. The [feature comparison](FEATURES.md) gives the state of each feature.

## Planned features

- **[PCI passthrough](pci-passthrough.md) of GPUs.** The guest has addresses for their large BARs.
  No GPU has been tested.
- **Windows guests.** The Hyper-V interface that Windows requires exists (`cpu.hyper_v`). Windows
  itself has not been tested.

## Assurance

- An audit of all `unsafe` code and of the system call filters.
- Proofs that ranges of guest memory stay in bounds.
- At least 24 CPU-hours of fuzzing for each target, without open findings.
- A test of 72 hours that creates, forks, saves, restores and migrates VMs, without leaks of memory,
  threads, files or network devices.

## Features on request

Some features are not planned, because no user has needed them yet. Examples are SEV-SNP, vTPM, NUMA
topologies, virtio-gpu, live migration with local disks, and macOS as a host. They are marked as
"deferred" in the [feature comparison](FEATURES.md), or as "on request" in the
[README](../README.md#compared-with-firecracker-and-cloud-hypervisor).

If you need one of them, or a feature that is not listed, [open a feature
request](https://github.com/konradasb/kiln/issues/new/choose). Describe what you want to run: this
decides the order of the work.
