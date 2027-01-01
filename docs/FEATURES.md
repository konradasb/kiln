# Feature comparison

<!-- For maintainers: the rows come from the capabilities in decision 0013, requests from the issue
trackers of Firecracker and Cloud Hypervisor. Each section is a topic of the comparison in the
README, which `cargo xtask generate-readme` generates from this file. To add a feature, add a row in
the section of its topic, and run that command. -->

Features of Kiln, Firecracker 1.19.0 and Cloud Hypervisor 55.0. The columns of the other two VMMs
are based on their source. Numbers such as #5795 are issues of the project that the column
describes, as of 22 December 2026.

The Kiln column has one of these values:

- **works**: available through `kiln run` or another command, and tested on the hardware in the
  last column;
- **partial**: the code exists and is tested, but no command exposes it yet, or the necessary
  hardware was not available for a test;
- **written**: the code exists, and takes effect once the condition in the table is met;
- **planned**: there is no code yet;
- **deferred**: it will be built only on request;
- **not planned**: Kiln will not have it ([0211](decisions/0211-features-outside-the-scope.md)).

## Snapshots and live fork

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Snapshots to files, and restore in another process | yes | yes | works | A guest resumes counting where it was saved, in the same process, in another process and in a jail; a guest that replaces files in memory during the copy finds all of them intact ([0107](decisions/0107-live-memory-copy-for-snapshots.md)); truncated or modified files are refused | Intel |
| Lazy restore from a file, with pages shared between VMs | yes | yes | works | A guest finds its data intact, and is snapshotted again while most memory is still missing; a guest with a truncated snapshot is terminated and never reads zeros | Intel |
| Working set recorded, and prefetched on restore | no | no | works | A guest finds its data intact with a small, a large and a damaged working set; a VM that is still prefetching is snapshotted, ended and started again; a memory server receives it as a hint | Intel |
| Lazy restore from an external server | userfaultfd handshake, unversioned | no | works | A guest finds its data intact, served before it runs or while it runs; a server that crashes, stops responding or violates the protocol ends the VM with an error; server messages are fuzzed | Intel |
| Library for memory servers | example handlers | no | works, in Go and Rust | Go: a guest finds its data intact in chunks backed by files, bytes and zeros; a guest whose store fails ends with the reason. Rust: Kiln's own client without a guest; arbitrary messages | Intel |
| Restart of a memory server while VMs load their memory | no | no | works | Linux guests verify a file while their server is replaced, and are paused and stopped without one; a server that does not return, or has other memory; crashes in a loop; arbitrary messages ([0229](decisions/0229-memory-server-restarts.md)) | Intel |
| Status of whether a restored guest's memory is fully loaded, and an event when it is | no | in an error message | works | The reported sizes are those of the missing memory; the event arrives with the last chunk | Intel |
| New vsock CID for a restored guest | no | no | works | A guest answers on a CID that it did not have when it was saved | Intel |
| Restore onto different disks and vsock sockets | yes | no | works | Two guests from one snapshot each write to their own disk and answer on their own socket; a longer disk is refused | Intel |
| Correct time after a restore | on request, not the TSC | yes | works | After a month, uptime, wall clock and timers are correct, and Linux does not complain; all vCPUs agree to the tick | Intel |
| Restore with no time elapsed | yes | no | works | Timers and clocks continue from where they were, even if the VM waits before running | Intel |
| RNG reseed in a restored guest (VMGenID) | yes | yes | works | Linux reports it once in each of two clones, and not after a pause | Intel |
| Guest programs can detect that they run in a clone (VMClock) | yes | no | works | The numbers in `/dev/vmclock0` differ between the guest and each of two clones | Intel |
| Incremental snapshots | developer preview, merged manually | no | works | A chain is byte-for-byte identical to a full snapshot of the same instant; guests resume from it, also after a cancelled snapshot, a restart and device writes; a missing, wrong or damaged parent is refused | Intel |
| Guest runs while a snapshot of it is written, except for a short pause | no; must be paused | no; must be paused | works | A guest that replaces files in memory during the copy, and a guest that writes to its disks during the copy ([0106](decisions/0106-disk-copy-during-guest-execution.md), [0107](decisions/0107-live-memory-copy-for-snapshots.md)) | Intel |
| Merge a snapshot chain into one snapshot, including disks | memory only, onto the base | no | works | Byte-for-byte identical to the chain; guests resume from it, and from snapshots built on the one that it replaces ([0086](decisions/0086-merged-snapshots.md)) | Intel |
| Incremental snapshot during a lazy restore | no | no | works | The memory server is not asked for the remaining memory | Intel |
| Snapshots to and from pipes and sockets | no (#6030) | no | works | A Linux guest with a disk is restored from a pipe while the first one goes on; a chain of received snapshots; a reader that does not read, or closes the pipe; a client on a TLS connection that receives the snapshot, or leaves; arbitrary bytes and records as a stream | Intel |
| Snapshot cancellation, with the VM resuming immediately | no | no (#8586) | works | A client that disconnects, and a guest that resumes and is then snapshotted again; Ctrl-C during `kiln snapshot create` and `receive`, which leaves no files ([0141](decisions/0141-deferred-signals.md)) | Intel |
| In-memory live fork of a running VM | no | no | works | `kiln fork` creates 65 children, which all resume counting from the same instant; one outlives its parent's process and terminal | |
| A unique identity for each child of a fork | no | no | works | Two children have their own random numbers, clock page and vsock CID, and the parent is unaffected | Intel |
| Snapshot work in a separate process | no | no | deferred | | |

## Storage

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Raw disks (virtio-blk) with flush and read-only | yes | yes | works | Linux boots from one and writes to another; compared with an array | Intel |
| Disks on block devices such as NBD, claimed for exclusive use | yes, without a claim | yes, without a claim | works | A real NBD device whose server disconnects while Linux uses it; a claimed device, and one without a server | Intel |
| Copy-on-write overlay for disks, with a dirty bitmap | no (#5795) | qcow2 with a backing file, no bitmap | works | A model of host crashes at any step; Linux on two overlays of one disk; a guest that is killed, or copied; arbitrary bytes as an overlay | Intel |
| Overlays that are removed with their VM, with zero-cost flushes | no; by default no disk has flushes (`Unsafe`) | no | works | Nothing is left in the directory or in the map; a child reads its parent's writes after the parent has ended; Linux guest | Intel |
| Disks that fork with a running VM | no | no | works | A parent and two children, all Linux, write to one disk, and each reads only its own writes; the parent is snapshotted and started again | |
| Merge the disk layers of a running VM | no | no | works | A guest that writes continuously is forked 16 times, and again after a merge; it finds its last write after a restart | |
| Disks in snapshots, full or changed blocks only | no | no | works | Three guests resume from one template, each with its own disk; every disk of a chain holds what was written, also after forks; a guest writes to its disk, shuts down or reboots during the copy ([0106](decisions/0106-disk-copy-during-guest-execution.md)); an overlay with unexpected content is refused | Intel |
| Lazy disk fetch from a remote store | no (#5740, #6530) | no (#9027) | works | Linux boots from a [disk server](disks.md#disk-servers) that sends only the parts it reads; a restored and a forked VM connect by themselves; a disk is added to a running VM ([0228](decisions/0228-hotplug-of-served-disks.md)); a snapshot is restored while a server provides the layers of its disk ([0236](decisions/0236-disk-layers-from-a-disk-server.md)); the server ends, stops responding or reports a missing part; arbitrary messages ([0158](decisions/0158-disk-server-protocol.md)) | Intel, arm64 |
| Disk requests with many segments (`SEG_MAX`) | no (#6441) | yes | works | Linux reads and writes 512 KiB from 128 scattered pages in one request | Intel, arm64 |
| Disks larger than their image, with a separate size for each VM | no | qcow2 with a backing file | works | Linux writes to the end of a disk of twice the size of its image, also after a restart; a model of host crashes during a resize; layers of different sizes ([0120](decisions/0120-disks-larger-than-their-image.md)) | |
| Resize a disk while the guest runs | via a new path | yes, without a backing file | works | Files, block devices ([0085](decisions/0085-disks-that-change-their-size.md)) and disks with an overlay, also between forks and snapshots | |
| NVMe | no | no (#7725) | deferred | | |
| virtio-scsi | no | no (#7173) | not planned | | |
| Discard and write-zeroes for disks | discard, as an option with synchronous I/O | yes; discard as an option | works | Linux discards a range of a raw disk, and trims a file system on an overlay; both free storage on the host ([0126](decisions/0126-discard-and-write-zeroes.md)) | |
| [Direct I/O for disks](disks.md#direct-io), without the page cache of the host | no | yes | works | Arbitrary requests with any alignment are compared with an array, with and without an overlay; four queues write to different sectors of the same blocks; a fork, a snapshot and a compressed qcow2 image; Linux verifies aligned and unaligned data, also after a restore with and without the option ([0238](decisions/0238-direct-io-for-disks.md)) | Intel |
| [virtio-pmem](pmem.md) | yes | yes | works | Linux mounts ext4 with DAX, reads from a disk directly into a DAX file, and finds its files after a reboot and a restore; two VMs share a read-only image and cannot change it; Linux boots from a device; a fork; a truncated image; arbitrary requests | Intel, arm64 |
| [qcow2 images](disks.md#image-formats), read-only below an overlay | no | yes, also writable | works | Chains of random images are compared with an array in memory, and images of `qemu-img` with their source; Linux boots from a compressed image with a backing file, is forked and restored; arbitrary images ([0196](decisions/0196-foreign-image-formats.md)) | |
| [VHD, VHDX and VMDK images](disks.md#image-formats), read-only below an overlay | no | fixed VHD and flat VMDK; VHDX, also writable | works | Random images are compared with an array in memory, and images of `qemu-img` with their source; arbitrary images ([0196](decisions/0196-foreign-image-formats.md)) | |

## Networking

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Network on a tap device (virtio-net) with checksum and TCP offloads | yes | yes | works | Linux sends 64 MiB back over TCP, in frames far larger than the MTU; arbitrary frames into arbitrary buffers | Intel, arm64 |
| UDP segmentation offload | no | no | works | Which offloads are reported to the host | Intel |
| Mergeable receive buffers (frames spread over several chains) | yes | vhost-user only | works | As for the tap device, also with too few chains at first | Intel |
| A network that the VMM creates and removes with the VM | no | tap only | works | Guests reach external hosts and a name server through NAT, but not each other; nothing is left after `kill -9` | Intel |
| [Guest address by DHCP](networks.md) on such a network | no | no | works | A DHCP client in Linux receives the address, also if it may not reach anything else; a second card receives none; arbitrary requests | Intel |
| Restore onto different taps | yes | with file descriptors | works | A second guest reaches the host through another tap alongside the first; a tap with a different MTU is refused | Intel |
| AF_XDP network back end | no | no (#5162) | deferred | | |
| Metadata service over IPv6 | no (#6523) | no service | deferred | | |
| A separate network for each child of a fork | no | no | works | Four children and their parent talk to an external peer at once, the host reaches each, and the parent keeps its connections | Intel |
| [Such a network in a jail](jail.md#networking) | no | no | works | A new and a restored VM in jails have networks that a client created outside; their egress rules take effect and change while the guests run | Intel |
| [Egress rules](networks.md) | no | no | works | A guest reaches only certain addresses, ports and the name server, still answers the host, and the rules change while it runs; random frames | Intel |
| [Domain names in egress rules](networks.md#domain-names) | no | no | works | A guest reaches a site only after it has looked up the permitted name, also after a restore; other queries and private addresses are refused; arbitrary DNS messages | Intel |
| [Rootless networking (passt)](networks.md#userspace-networking) | no | no | works | A guest of an unprivileged user reaches other hosts and answers on a published port, also after a restart; restores, forks and rules for what the guest may reach; a passt process outside the jail of the VM ([0144](decisions/0144-connection-to-a-running-passt.md)); an arbitrary byte stream in place of passt | Intel, arm64 |
| [vhost-net](networks.md#vhost-net) | no (#3707) | no | works | Linux exchanges data over two queue pairs before, during and after a snapshot, and after a restore; 50 changes between Kiln and the kernel, each with recorded writes; an invalid descriptor; a child that the kernel serves, and one for which it refuses; a card that a running guest gets; a jail | Intel |
| macvtap | no (#1933) | yes | deferred | | |
| vDPA | no | yes | not planned | | |

## Security and isolation

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Seccomp filter for each thread type, including the main thread | yes | yes | works | Each violation ends a process; all other tests run with the filters on | Intel, arm64 |
| Landlock for every thread, with no rules to write | no | optional, with rules | works | Threads attempt forbidden operations; all other tests run with it on | Intel |
| Guest-facing threads cannot open files or create an io_uring | no | no | works | Same as above | Intel, arm64 |
| A disk's io_uring operates only on that disk | yes | for any file | works | It refuses other files and operations | Intel, arm64 |
| Host checks for cross-VM information leaks: vulnerabilities, SMT, merged memory | a script in its repository, `devtool checkenv` | no | works | Mock host directories | Intel |
| Built-in jailer | separate program | no | works | Linux boots in one, and the process is inspected from outside | Intel |
| Jail in a root populated by the caller | yes | no | works | Existing contents are kept, and links do not lead elsewhere | Intel |
| A cgroup for each thread type | one for the process | no (#9340) | deferred | | |
| Physical KASLR for the guest | no (#6590) | no | deferred | | |
| Proofs that guest-chosen ranges stay in bounds | some, with Kani (#6521) | no | works | Proofs with Kani for guest memory, virtqueues, PCI registers and configuration spaces, disk sectors and overlays ([0223](decisions/0223-proofs-with-kani.md)) | any |
| Deadlock-free crash handling | no (#6416 to #6419, #6462) | handles only SIGINT and SIGTERM | works | Fatal signals at random moments, stack overflows, panics and failed allocations end the process with a report | Intel |
| SEV-SNP with measured boot and IGVM | no | yes | deferred | | |
| vTPM | no | yes | deferred | | |
| TDX | no | removed (#9112) | not planned | | |

## Memory

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Opt-in KSM | no | yes | not planned | | |
| Balloon with statistics and reporting | yes | yes | works | Guests give up memory and take it back, report unused memory, and keep their balloon after a restore, also while memory is still missing | Intel |
| [Free page hinting](decisions/0100-free-page-hinting.md) | developer preview, can lose guest data | no | works | A guest gives back free memory at once, before a snapshot and after a restore; a guest that writes to memory after it has named it as free loses nothing; incremental snapshots across a run | Intel |
| Memory hotplug (virtio-mem) | yes | yes | works | Guests receive memory, use it and return it, and keep their data after a restore, a chain of incremental snapshots and a fork | Intel |
| [Reserved huge pages](memory.md#huge-pages) | yes | yes | works | Guests in pages of 2 MiB boot, reboot, and keep their data after a restore into reserved and transparent pages; a shortage of pages is an error at the start | Intel, arm64 |
| [Prefaulting](memory.md#prefaulting) | no | yes | works | All memory of a guest is resident at the start, after a restart and after a restore, with each kind of page | Intel, arm64 |
| Memory zones and NUMA binding | no | yes | deferred | | |
| Guest memory outside the host's direct map | no (#4522) | no | deferred | | |

## API and SDKs

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| VM spec in TOML and JSON, with a JSON Schema generated from the code | JSON, with a hand-written OpenAPI file | JSON for the API, likewise | works | A file with every field; arbitrary JSON | any |
| Stable error codes, each with an explanation | no | no | works | Every code has a section in `docs/errors.md` | any |
| API on a Unix socket | yes | yes | works | The binary itself, with a Linux guest; arbitrary bytes as a request | Intel |
| API over TCP with mutual TLS | no | no | works | Clients with and without a certificate, including `curl`; all SDKs and the commands with a Linux guest: events, console, `exec`, `cp`, snapshots, lifecycle | Intel |
| A single request that creates and starts a VM | no | no | works | Same as above | Intel |
| VM event stream for subscribed clients | no | a file, or D-Bus | works | `kiln events` with a Linux guest; clients that reconnect, or do not read; arbitrary history as input | Intel |
| Feature discovery by clients | version only | build features only | works | Root, a jail and a user without KVM; the names are compared with their documentation | Intel |
| OpenAPI document generated from the code | hand-written | hand-written | works | Compared against a copy in the documentation | any |
| Rust SDK | no | no; a crate that sends JSON as text | works | Kiln's own server; a real Kiln, with a Linux guest: snapshots and forks | Intel |
| Go SDK | separate project | no | works | Its types are compared with the documents; a real Kiln, with a Linux guest: snapshots, forks, commands, copies, and checkpoints of jailed VMs that move and fork | Intel |
| Python SDK | no | no | works | Its models are generated from the API document; a real Kiln, with a Linux guest: snapshots, forks, jails, commands and copies | Intel |
| TypeScript SDK | no | no | works | Its types are generated from the API document; a real Kiln, with a Linux guest: snapshots, streams, forks, tap devices, jails, commands and copies | Intel |
| [TCP ports of a guest without a network card](guest-agent.md#tcp-ports-of-the-guest), with `kiln forward` and the SDKs | no | no | works | 20 MB in both directions through a server on the loopback address of the guest; 20 clients at the same time; a server that starts late; a VM that stops during a transfer | Intel, arm64 (nested) |
| Guest agent, with `kiln exec` and `kiln cp` | no | no | works | Commands with input, output, a terminal and exit codes; file trees in both directions; a guest that sends more than the maximum size; fuzzing with a guest that sends arbitrary names | Intel |
| [Guest metadata](metadata.md) | yes | no | works | A guest requests a token and reads values, including 60 KB at once, with no network that leads anywhere; it reads different values after a change, a restore and a fork; arbitrary segments in arbitrary order | Intel |
| [File descriptors for every resource](INTERFACE.md#file-descriptors-in-place-of-paths) | no | partial (#7704) | works | A guest uses a kernel, disks, an overlay, a tap device, a vsock socket and a console log that were passed as descriptors, also after a restore; an unprivileged user runs a VM on disks that only root can open; a guest is restored from open snapshot directories, from the open files of snapshots, and from an open connection to a memory server | Intel |

## Command line and console

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Pause and resume a VM | yes | yes | works | A paused guest prints nothing, then continues; also through the API | Intel |
| [Deadline](deadlines.md) at which a VM pauses or stops unless a client extends it | no | no | works | A VM is paused and stopped in every state without a client, and cannot start again before an extension; a stopped process of a VM is killed by the kernel; a snapshot, a fork and a migration ([0227](decisions/0227-vm-deadlines.md)) | Intel |
| Start a stopped VM again in the same process | no | yes | works | Linux after a restart, a power-off, and a kill at any time; also through the API | Intel |
| Guest reboot without ending the VM | no | yes | works | Linux with two vCPUs reboots twice and finds all devices | Intel |
| Console to a file | yes | yes | works | `kiln run` with a spec that requests it | Intel |
| A single command that runs a VM from flags, a file or both | a JSON file | flags | works | The binary itself boots Linux | Intel |
| [VMs from container images](oci-images.md), without Docker or root | no | no | works | An unprivileged user runs the program of an image; user, environment, signals, terminal and exit codes; a background VM is stopped, started again, saved and forked; clients attach to a running program and detach; `e2fsck` checks the disks; arbitrary layers are fuzzed | Intel |
| Container images from registries, with the credentials of `docker login` or `podman login` | no | no | works | A registry in the test process, which refuses tokens, redirects requests, interrupts downloads and changes content; a second command continues a download, also from a changed file ([0241](decisions/0241-continued-image-downloads.md)); a credential helper; arbitrary responses are fuzzed; images of Docker Hub and GHCR | Intel |
| Commands for managing many VMs, without a daemon | no | no; `ch-remote` for one socket | works | The binary itself, with a Linux guest, including kills | Intel |
| Background VMs that can be started again [after a restart of the host](operations.md#restart-of-the-host) | no | no | works | A VM and its clone are stopped after the restart, and boot again with their spec; damaged records are reported ([0221](decisions/0221-records-of-background-vms.md)) | Intel |
| Attach to and detach from a VM's console | no | socket | works | Programs and a pseudo-terminal, with a Linux guest | Intel |
| Console to a FIFO, whose reader may connect and disconnect | existing FIFO only | no | works | A reader before, after and never; a guest that prints 1 MiB at once | Intel |
| Size limit for the console log file | rate only | no | works | Linux prints more than the log keeps; the file's size on the host | Intel |
| A key that ends the VM from its console | no | no | works | A pseudo-terminal | Intel |
| Shell completions and man pages | no | no | works | The bash script completes, and the zsh script parses; a test parses every example in the help | Intel |
| Guest shutdown request | Ctrl-Alt-Del, via a keyboard | ACPI power button | works | ACPI power button; `kiln stop` and `SIGTERM` wait, and kill a VM that does not comply in time. Linux guest | Intel |
| Configurable exit on power-off | no | yes | works | `kiln serve` with both settings, and how each process ends | Intel |
| Host check, with a fix for each problem | a script for its developers | no | works | Mock host directories; a container without KVM | Intel, arm64 |
| Configurable process exit when its VM ends | always exits | yes | works | Linux powers off, and crashes, with a client subscribed | Intel |

## Devices and I/O

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Split virtqueues, event index | yes | yes | works | Two sleeping threads; arbitrary bytes as a queue | Intel |
| Indirect descriptors | no | yes | works | Unit tests | Intel |
| Virtio over PCI, version 1 | yes | yes | works | Linux finds and uses a device; arbitrary register accesses | Intel |
| Guest-host streams (vsock) | yes | yes | works | The host runs commands in Linux; a driver that sends arbitrary data | Intel |
| Vsock connections to the guest over the API, also from another host | no | no | works | Commands and copies of 8 MiB through `kiln expose` with a Linux guest, from the command line and all SDKs | Intel |
| Reason for a refused vsock connection | no | no | works | Unit tests | Intel |
| Vsock connections survive a pause | yes | yes | works | Paused 20 times with data in flight | Intel |
| Random numbers (virtio-rng) | yes | yes | works | Linux requests and receives them; a driver that breaks the rules | Intel |
| Packed virtqueues | no | no (#2836) | deferred | | |
| In-order completion for network and disks | vsock only | vsock only | deferred | | |
| Polling of the avail ring | no | no (#9670) | deferred | | |
| virtio-gpu and virtio-input, with VNC and screenshots | no | no | deferred | | |
| Datagrams over vsock | no | no (#6307) | deferred | | |
| Multi-port console | no | no (#8234) | deferred | | |
| Untrusted vhost-user and vfio-user back ends | no | no (#7044, #8392, #7190) | deferred | | |
| [A device framework, with an example](writing-a-device.md) | no | no (#7635, #7701) | works | The example is the entropy device of every VM: a driver that violates the protocol, arbitrary requests, and different random numbers after a restore and a fork | Intel |
| Rate limiters | yes | yes | works | Guests write to disks and talk to the host no faster than their limits, two disks share one limiter, a VM is snapshotted while its requests wait, and a limit changes during a write | Intel |
| [Host directory sharing (virtio-fs)](shared-directories.md) | no | with `virtiofsd` | works | Guests read and write files, also in a read-only directory and in a jail; open files survive renames, a restore on another path and a live fork; an overlay file system on a directory with extended attributes; a killed file server; arbitrary requests and replies | Intel |
| Disks on a host that forbids io_uring | yes | yes | works | Linux verifies its data on a thread whose filter forbids it, also after a restore, and on ext4 with the writes in the worker; the disk tests with both methods | Intel |
| Multiqueue disks | yes | yes | works | Linux uses a queue for each vCPU and verifies its data, also after a restore; a fork; a flush that covers all queues; a broken queue; arbitrary requests to several queues | Intel |
| Multiqueue network | no | yes | works | Linux uses a queue pair for each vCPU and transfers data over 16 connections, also after a restore; forked guests with two pairs; a pair that the driver does not use; invalid commands; arbitrary requests to several pairs | Intel |
| [Generic vhost-user](vhost-user.md) | disks only | yes | works | Linux verifies the data of a disk with each kind of page, while its back end restarts, after reboots without a back end, and after a restore on another socket; TCP over passt, also after a restart of passt; a network card with two queue pairs, also after a restore; a disk that is [added](hotplug.md#adding-a-vhost-user-device) to a running VM, and its connection after a restart of the back end ([0249](decisions/0249-hotplug-of-vhost-user-devices.md)); memory and pmem devices that are added to a VM with a back end; snapshots of a running guest, incremental snapshots, a reclaim and a migration with the writes of a back end ([0250](decisions/0250-write-log-of-vhost-user-back-ends.md)); a console whose back end has state, after a restore and a migration ([0251](decisions/0251-state-of-vhost-user-back-ends.md)); arbitrary replies of a back end | Intel, arm64 |
| [PCI device hotplug](hotplug.md) | yes | yes | works | Linux uses disks, network cards, [pmem devices](hotplug.md#adding-a-pmem-device) and a PCI device of the host that are added while it runs, and releases them on request or by itself; a DAX file as the buffer of disk requests during the removal of its device; a reboot, a snapshot and a live fork with a pending removal; restarts of the VM; arbitrary register accesses | Intel, arm64 |
| [Host directories added to a running VM](hotplug.md#adding-a-shared-directory) | no | with `virtiofsd` | works | Linux mounts a directory that is added while it runs, and releases it; a read-only directory; a restart, a fork, a snapshot and a restore ([0237](decisions/0237-hotplug-of-shared-directories.md)) | Intel |
| [PCI passthrough (VFIO)](pci-passthrough.md) | developer preview | yes | works | Linux operates a network card and two NVMe disks of the host with its own drivers, also after a reboot and with added memory; the disks access the registers of each other; iommufd and containers; a jailed VM uses the device; a snapshot is refused; 64-bit BARs above the RAM; a fuzz target with arbitrary configuration spaces and BARs of a simulated device | Intel, AMD |
| virtio-iommu | no | yes | deferred | | |
| Watchdog | no | yes | deferred | | |
| virtio-console | no | yes | deferred | | |
| Seqpacket over vsock | no | yes | deferred | | |
| vfio-user | no | yes | not planned | | |

## Boot, CPUs and platforms

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Boot vmlinux by PVH, or by the 64-bit protocol without it | yes | PVH only | works | Boots Linux to its init | Intel |
| Boot bzImage | yes | yes | works | Same as above | Intel |
| [Compressed kernels of distributions](guest-distributions.md) on aarch64 | no | no | works | Linux boots from gzip and from Zstandard in two EFI programs; the kernels of the distributions; damaged and arbitrary files, also against another decoder | arm64 (nested) |
| [Unified kernel images](guest-distributions.md#unified-kernel-images), with their initramfs and command line | no | no | works | Linux boots from one file, and runs the init in its initramfs with the arguments of the file and of the spec; arbitrary files are fuzzed ([0247](decisions/0247-unified-kernel-images.md)) | Intel |
| CPUID and MSRs for Intel | yes | yes | works | Linux reports no problems | Intel |
| CPUID and MSRs for AMD | yes | yes | works | All tests with guests, on GitHub's virtual machines ([0073](decisions/0073-tests-on-other-processors.md)) | AMD (nested) |
| Multiple vCPUs | yes | yes | works | Linux brings up three, each with its own timer | Intel |
| Serial port, i8042 reset, RTC | serial and i8042 | yes | works | Linux uses all three | Intel |
| ACPI tables, hardware-reduced | yes | yes | works | Linux accepts them without complaint | Intel |
| Reset through ACPI | no | yes | works | Unit tests | Intel |
| Userspace I/O APIC | no | yes | works | A guest on KVM | Intel |
| MSI-X | yes | yes | works | A guest on KVM | Intel |
| riscv64 | no (#5227) | experimental (#6978) | not planned | | |
| [macOS on Apple Silicon as the host](macos.md) | no (#2845) | no | works | Linux guests with one and two vCPUs boot, use their disks, are paused and restarted; a compromised VM process can neither open files, nor start programs, nor use the network; a guest reaches a server of its network and answers on a published port, but does not reach the loopback interface of the host; a guest and the host change files in a shared directory, and links do not lead out of it; a container image is pulled from a registry, and its program runs in the foreground and in the background; a guest continues after a restore, in several VMs, with its memory, disks, timers and network, and so do the clones of a running guest; a chain of incremental snapshots has all changes; a running guest moves to another process with its memory and its network; missing features are refused by name | Apple M4 |
| Persistent UEFI variables, and Secure Boot | no | no (#8430) | deferred | | |
| Boot order for the firmware | no | no (#8192) | deferred | | |
| Configurable guest TSC rate | only on restore | no (#9447) | deferred | | |
| [CPU templates and profiles](cpu-profiles.md) | yes | experimental | works | A guest with a level finds no other features, also after a restore and a restart; one with the profile of its host misses nothing; the profile that several hosts have in common, for random sets of features; a check of a snapshot before its restore, also with a feature that no processor has. No restore on another processor model yet | Intel |
| aarch64 guests | yes | yes | works | All tests with Linux guests on Apple Silicon, and the benchmarks on AWS Graviton3 | arm64 |
| Scalable vectors (SVE) for aarch64 guests | with a custom template | yes | works | A guest continues with the contents of its vectors in another VM; a guest whose profile hides SVE, also after a restore and a restart | arm64 |
| [vCPU hotplug](hotplug.md#vcpus) | no | yes | works | Linux receives vCPUs and releases them, also those of the boot; a reboot, a snapshot and a fork with a pending request; pauses during a change; a vCPU that the guest may not use does not run, and its start is an error; arbitrary register accesses | Intel, arm64 |
| [Nested virtualization](nested-virtualization.md) | not supported | yes | works | Kiln runs a VM in a guest, which continues after a restore and in an incremental snapshot; without the setting, the guest has no such instructions. Only for x86-64 | Intel, AMD (nested) |
| [UEFI firmware](firmware.md) | no | yes | works | An EFI program boots with EDK2 and with rust-hypervisor-firmware, reboots, and continues after a restore; [eight cloud images](firmware.md#tested-images) with hotplug, a fork, a snapshot and a restore; arbitrary register accesses. Only for x86-64 | Intel |
| Windows guests | no | yes | planned | The Hyper-V interface of KVM (`cpu.hyper_v`) works with minimal guests: the clock page, the interrupt controller, the timers and crash reports, also in a second VM. Windows itself has not been tested | Intel |
| NUMA topology and pinning | no | yes | deferred | | |
| 256 or more vCPUs | no | yes | deferred | | |
| fw_cfg and SMBIOS | no | yes | deferred | | |
| MSHV as the hypervisor | no | yes | not planned | | |
| Nitro as the hypervisor | yes | no | not planned | | |

## Observability and debugging

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| [Guest crash dump as an ELF core](crash-dumps.md) | no (#6067) | on request, x86-64, with the build option `guest_debug` | works | A running and a paused guest: the dump has all of the memory, the registers and the kernel description, as a file and as a stream, and does not affect incremental snapshots ([0188](decisions/0188-crash-dumps.md)) | Intel |
| [Crash dump on guest panic](crash-dumps.md#on-a-panic-of-the-guest) | no (#6067) | no | works | A kernel that halts, resets at once or is stopped by Kiln, several panics of one VM, and a kill during the dump | Intel |
| [Snapshot on guest panic](snapshots.md#snapshots-at-a-panic) | no | no | works | A kernel that halts, resets at once or is stopped by Kiln, a second panic, a kill during the snapshot, a full disk, a panic while a client copies the disks, a child of a fork, and a crash dump of the restored guest ([0239](decisions/0239-snapshots-at-a-guest-panic.md)) | Intel, arm64 |
| [Per-vCPU KVM statistics](metrics.md#statistics-of-kvm) | no (#6288) | no | works | A running guest has exits, and a halted vCPU has a histogram of its waits ([0187](decisions/0187-kvm-statistics-as-metrics.md)) | Intel |
| [Metrics](metrics.md) | yes | yes | works | The metrics reflect the activity of guests with disks, a network, a shared directory, sockets and a balloon, those of several VMs merge into one document, and a stopped VM has the reason for its stop, also after its process was killed ([0195](decisions/0195-stop-reasons-as-metrics.md)) | Intel |
| [Grafana dashboard and Prometheus alert rules](monitoring.md) | no | no | works | Every query names existing metrics and labels, and uses `rate()` or `increase()` for counters; unit tests of the alerts with `promtool`; an import into Grafana 13.4.0 with three simulated hosts ([0193](decisions/0193-dashboard-and-alert-rules.md)) | not hardware-specific |
| [GDB stub](debugging.md) | build option `gdb`, before the boot | build option `guest_debug`, hardware breakpoints only | works | A Linux guest with one and with several vCPUs, also in a confined process: software and hardware breakpoints, a watchpoint, single steps, general, system, floating-point and vector registers, memory, an interrupt, a reboot, a panic, a lost connection, and a boot from its first instruction ([0190](decisions/0190-gdb-stub.md)) | Intel, arm64 |
| [Tracing with OpenTelemetry](tracing.md), and [JSON logs](tracing.md#logs) | no | its own format, with a build option | works | The spans of creation, pause, snapshot, fork and hotplug are children of the span of the caller; export over TCP, to a Unix socket, to a file and from a jail; a missing collector delays nothing ([0189](decisions/0189-opentelemetry-tracing.md)) | Intel, arm64 |
| Guest panic detection (pvpanic), with an event and an optional stop | no | optional; logs an event | works | Linux without an init program, with each way to reset; a kernel that halts, also after a restore; a VM that stops at the panic; a crash by sysrq followed by a restart ([0104](decisions/0104-guest-panic-reports.md), [0142](decisions/0142-immediate-panic-reports.md)) | Intel, arm64 |

## Migration and live upgrade

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Live upgrade of the VMM under a running VM | no | local migration, with shared memory | deferred | | |
| VMs preserved across a host kernel update | no | no (#8852) | deferred | | |
| Live migration with local disks that have no overlay | no | no (#8006) | deferred | | |
| Live migration with [copied overlays](migration.md#copied-overlays) of disks | no | no (#8006) | works | A guest that writes to its disk during the copy, and compares every block after its arrival; layers of a snapshot, an existing file, invalid messages, and a crash of the destination at every step ([0254](decisions/0254-migration-of-persistent-overlays.md)) | Intel |
| Live migration over RDMA | no | no (#7395) | not planned | | |
| Live migration, precopy | announced | yes | works | a running guest with a disk, a paused guest, a disk with a temporary overlay, a pmem device, a guest that writes too fast, a refusing and a lost destination; a bridge that learns the new port of a silent guest; an arrival as a background VM; all SDKs, also over TLS; two hosts by hand ([0175](decisions/0175-live-migration-by-precopy.md)) | Intel |
| Live migration, postcopy | announced | experimental | deferred | | |
| Migration of VFIO device state | no | yes | deferred | | |

## Releases

| Feature | Firecracker | Cloud Hypervisor | Kiln | Test coverage | Verified on |
|---|---|---|---|---|---|
| Signed releases with provenance | no (#6117, #5597) | no | works | The release workflow verifies the signatures of the archives and packages after publication | |
| deb, rpm and Homebrew packages | no (#5344) | deb and rpm, from the Open Build Service | works | The packages are installed and removed on Debian, Ubuntu, Fedora and AlmaLinux, and the formula with Homebrew on Linux | |
| Builds with PGO and BOLT | no (#3456) | no (#5768) | deferred | | |
