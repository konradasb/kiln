<!--
The changes since the latest release. A change that users notice adds a list item here, in the same
pull request. CHANGELOG.md and the website do not contain this file. Links must be absolute, because
the release page on GitHub shows this text.
-->

This release runs VMs on Macs with Apple silicon, keeps background VMs across restarts of the host,
and adds deadlines, direct I/O, hotplug of more devices and migration with local overlays. It also
fixes many errors, some of which could lose data of a guest: in overlays, snapshots, forks and
migrations. All users should upgrade. Specs, snapshots, overlays and API clients of Kiln 1.0 continue
to work, except for the cases in the section "Upgrade".

## Highlights

- **VMs on a Mac.** `kiln run` boots aarch64 Linux guests and container images on Apple silicon with
  macOS 26, with snapshots, forks and live migration. The guest agent corrects the clock of a guest
  after the Mac has slept. In 1.0, Kiln was only a client on macOS. See [VMs on a
  Mac](https://github.com/konradasb/kiln/blob/main/docs/macos.md).
- **Background VMs survive a restart of the host.** `kiln ps` lists them as stopped, and
  `kiln start` boots them again. `kiln attach` connects the terminal to the program of a background
  VM from a container image.
- **More hotplug.** Shared directories, pmem devices, vhost-user devices, disks with a disk server
  and network cards with vhost-net can be [added to a running
  VM](https://github.com/konradasb/kiln/blob/main/docs/hotplug.md).
- **Deadlines and snapshots at a panic.** A VM pauses or stops at its
  [deadline](https://github.com/konradasb/kiln/blob/main/docs/deadlines.md), unless a client extends
  it. `lifecycle.panic_snapshot` [saves a guest whose kernel
  panics](https://github.com/konradasb/kiln/blob/main/docs/snapshots.md#snapshots-at-a-panic).
- **Migration without shared overlays.** `kiln migrate --copy-overlay disk0` [copies the
  overlay](https://github.com/konradasb/kiln/blob/main/docs/migration.md#copied-overlays) of a disk
  while the guest runs.
- **Remote images and memory.** Disk servers also provide layers and the disks of snapshots, and VMs
  survive a restart of their [memory
  server](https://github.com/konradasb/kiln/blob/main/docs/memory-server-protocol.md#restarts).
- **Operation with systemd and Prometheus.** The packages contain a [systemd
  template](https://github.com/konradasb/kiln/blob/main/docs/operations.md#systemd) for jailed VMs
  and a timer for metrics. New metrics and alerts report failed operations and VMs that do not
  respond.
- **Less latency.** With vhost-net, a TCP request and its response take 37 µs instead of 48 µs on an
  Intel Pentium J5040. A restored guest answers 4.49 ms instead of 4.95 ms after the start of its
  process on an AWS `m7i.metal-24xl` host (Intel).

## Upgrade

Follow the [procedure for
upgrades](https://github.com/konradasb/kiln/blob/main/docs/operations.md#upgrades). Running VMs keep
the process of Kiln 1.0, and the new commands work with them. The fixes apply to a VM after a new
start, a restore from a snapshot, or a migration to this release.

**Before the upgrade**

- **Rollback.** New snapshots have the format 4, which Kiln 1.0 cannot read. Keep the earlier
  snapshots until you no longer need to return. A VM cannot migrate from this release to Kiln 1.0.
  Both versions can use the same disks, overlays and container images, except for an overlay that
  an interrupted migration or merge has left incomplete. After a restart of the host, Kiln 1.0 does
  not list the background VMs of this release: read the rules for
  [downgrades](https://github.com/konradasb/kiln/blob/main/docs/operations.md#downgrades) first.
- **SDKs.** Upgrade the program `kiln` before the SDKs. The functions that launch a process, such as
  `launch`, now fail with an earlier program, because they use the new option `--launch-id`.
- **Fleets.** Live migration with copied overlays needs this release on both hosts. If one side is
  Kiln 1.0, a wrong counter frequency is still detected only after the copy of the memory.

**After the upgrade**

- **Background VMs of Kiln 1.0** have no record on the disk until `kiln start` creates their process
  again. Until then, they are lost at a restart of the host. Stop and start them once.
- **Container images** are converted to a new version of the disk format. Existing disks remain in
  use. Run `kiln image pull` or `kiln image import` again, and create the VMs again, if the upper
  layers of an image replace everything in the first 128 MiB of the disk, such as after
  `RUN chown -R` in an image built from scratch: the guest could not create directories on such a
  disk, and marked its file system as damaged. Keep the earlier disk while a VM or a snapshot needs
  it, because only Kiln 1.0 can create it again.
- **The guest agent** of a VM stays the same until the VM is created again. In your own images,
  replace `kiln-agent`. `kiln attach`, `kiln exec --user 1000:1000`, more than about 170 commands at
  once, the end of input for a command with a terminal, the check of links in `kiln cp`, and a wait
  of up to 40 s for a busy server in `kiln forward` need the new agent.
- **Certificates for remote access.** `ssl.create_default_context` in Python 3.13 and later refuses
  certificates from the previous [commands in the
  guide](https://github.com/konradasb/kiln/blob/main/docs/remote-access.md#certificates), because
  they lack extensions that RFC 5280 requires. Create new ones for such clients. Kiln and its SDKs
  accept both.
- **systemd.** The packages install the template `kiln@.service`. A file with this name in
  `/etc/systemd/system`, as in the guide for Kiln 1.0, takes precedence over it. Compare the two
  before you remove your own.
- **Monitoring.** Import the dashboard and the [alert
  rules](https://github.com/konradasb/kiln/blob/main/docs/monitoring.md#alerts) again.

**Commands and specs that are now refused**

- `kiln run` and `kiln image import` refuse an OCI layout with several images for the host without
  `--select`. They used the first one, which could be a replaced image after a second `skopeo copy`
  to the same tag.
- `kiln disk merge --vm` without `--disk` refuses a running VM if several of its disks have a
  temporary overlay or several layers.
- `kiln start` refuses a VM that `kiln migrate` has moved to another host, and `kiln migrate`
  refuses a VM from a container image whose initramfs is missing at the destination.
- `kiln update --net id=1,…` fails, because the ID is not a text. It changed the card `net0`. The
  correct form is `id="1"`.
- `kiln run -e NAME` fails if the value on the host is not UTF-8.
- A kernel, firmware or initramfs that is a FIFO is refused, and so is a FIFO without a reader for
  the console output or `lifecycle.panic_dump`. Use `serial.output = "fifo"` for a later reader.
- An ELF kernel or firmware has at most 128 segments, and an archive of `docker save` at most 1,000
  images. An aarch64 kernel that consists of several compressed files in a row is refused.
- A restore or a migration with `cpu.performance_counters` fails with `KILN-E0501` if the host has
  fewer counters.
- While a guest is paused for its migration, changes of its settings fail with `KILN-E0502`, and so
  does `kiln pause`.

**Different behaviour**

- **Network policy.** `reach = ["internet"]` and domain names no longer permit 168.63.129.16, at
  which Azure serves the configuration of a VM. Name the address if a guest needs it.
- **Process of a VM.** It keeps only the environment variables that it needs, such as `PATH` and
  `HOME`. As root without a jail, its threads keep only the capability `CAP_IPC_LOCK`, and
  `CAP_DAC_OVERRIDE` where they remove or connect to Unix sockets. It raises its limit of open files
  to the hard limit, and keeps [512
  descriptors](https://github.com/konradasb/kiln/blob/main/docs/jail.md#restrictions) for the API,
  snapshots and forks. A VM with `lifecycle.hotplug` has one more idle process.
- **vhost-net** polls for up to 20 µs before it sleeps. It can occupy up to one CPU of the host
  while a guest exchanges small messages without a pause.
- **API sockets.** The commands and the SDKs for Rust, Go and Python connect only if the process
  belongs to the owner of the socket, to root or to the current user. They and the SDK for
  TypeScript follow a symbolic link only if root or the current user controls it.
- **Limits of the API.** A process serves at most 40 event streams. While it has more than 40
  connections, it closes those whose client has kept it waiting for 2 s. A snapshot or crash dump to
  a stream fails if the reader accepts no data for 5 minutes. At the limit of 1,024 vsock
  connections of the host, a new one replaces the oldest that has sent no request.
- **Error codes.** A lack of open files or memory on the host is always `KILN-E0104`. If the outcome
  of a migration is unknown, `kiln migrate` and the SDKs report `KILN-E0522`. A snapshot or a fork
  that waits for more than 5 s for a disk fails with `KILN-E0903`. A snapshot of a guest that shuts
  down or reboots at this moment fails with `KILN-E0504`.
- **Exit codes.** `kiln exec` and `kiln run IMAGE` exit with 125 if they cannot write the output or
  read the input. `kiln run` with `lifecycle.on_stop = "stay"` reports a crash also after `kiln rm`,
  instead of exiting with 0. `kiln device add`, `kiln fork`, `kiln rm --stopped`, `kiln metrics` and
  `kiln doctor` report failures also if nobody reads their output.
- **Logs.** The text log of a VM contains its name, such as `warn: web: …`. Programs that parse logs
  should use `--log-format json`.

**SDKs and crates**

- **All SDKs.** A fork creates a new overlay beside the previous one only if that file is an overlay
  that the program can read. Otherwise, specify the location. `events` connects again after the end
  of a stream.
- **Go.** A process can have at most 256 connections to a server of `memoryserver` or `diskserver`:
  increase `ConnectionsPerProcess` if your program opens those of more VMs. The servers pass files
  for reading only, and `diskserver` removes the write permissions of the group and of others from
  the cache file. The window of a memory server is at most 64 offers. In overrides, an empty
  `HostPorts`, `Layers` or `ReferencedFiles` now removes the saved values.
- **Python.** A lost connection raises a `ConnectionLostError` or `NotConnectedError`, where it
  raised a `TimeoutError`, `BrokenPipeError` or `ConnectionResetError`. `launch` raises a
  `LaunchError` if the program does not exist.
- **TypeScript.** `Client.create`, `run` and `restore` report an invalid argument by a rejected
  promise. The environment variable `NODE_TLS_REJECT_UNAUTHORIZED` has no effect.
- **Rust.** A lost connection is an `Error::Interrupted`, where it was an `Error::TimedOut`. A
  snapshot with `SnapshotDisks::Named` fails for a disk that does not exist or has no overlay.
- **Crates without stable interfaces.** A program with several threads that uses `kiln-vmm`,
  `kiln-block` or `kiln-file-server` must call `allow_forks_with_threads` before it starts a file
  server or a ring server.

## Changes

**Disks and images**

- `direct_io = true` [bypasses the page cache of the
  host](https://github.com/konradasb/kiln/blob/main/docs/disks.md#direct-io).
- A disk server can provide the `layers` of a disk (`layer_server`), and the disks of a snapshot
  with `kiln snapshot restore --disk-server`.
- A VM survives a restart of its memory server if the server uses version 2 of the protocol. In the
  libraries, set `Memory.Identity` (Go) or call `Memory::with_identity` (Rust).
- `kiln disk merge --vm` also merges layers from temporary overlays. Previously, a VM with such an
  overlay could be forked at most 16 times with writes in between.
- The crate
  [`kiln-content-server`](https://github.com/konradasb/kiln/blob/main/crates/kiln-content-server/README.md)
  is a Rust library for memory servers and disk servers.
- Reads of a disk with an overlay are faster if small blocks of the overlay and of its base
  alternate and are not in the page cache of the host: 80 MiB/s instead of 39 MiB/s for blocks of 4
  KiB (sequential reads of 128 KiB one at a time, medians of 4 boots, SATA SSD).

**Snapshots, forks and migration**

- `kiln snapshot inspect` prints the CPU features that a host needs, and `kiln cpu check` [compares
  a snapshot with the
  host](https://github.com/konradasb/kiln/blob/main/docs/cpu-profiles.md#requirements-of-a-snapshot).
- A restore accepts [open
  files](https://github.com/konradasb/kiln/blob/main/docs/snapshots.md#restores-from-open-files) in
  place of the files of a snapshot, also in a jail and for snapshots with disks.
- VMs with [vhost-user devices](https://github.com/konradasb/kiln/blob/main/docs/vhost-user.md) of
  all types can be saved if the back end can save its state, and can have `memory.max`. If it logs
  its writes, they can also be migrated, and run during a snapshot.
- The host kernel also serves the vhost-net cards of forked VMs.
- The first line of `state` has a [checksum of its
  own](https://github.com/konradasb/kiln/blob/main/docs/snapshot-format.md#state), which a restore
  also verifies for the parents of a snapshot.
- Snapshots identify the contents of their disks. A restore and `kiln snapshot merge` refuse the disk
  file of another snapshot of the same VM.
- A migration checks the counter frequency of the destination before it copies the memory.
- Full snapshots of forked VMs skip unused memory, if the host has no swap space. For a guest with
  512 MiB in a Linux VM on an Apple M4, a snapshot takes 13.9 ms instead of 37.8 ms.
- A restored guest answers earlier after the start of its process: 4.49 ms instead of 4.95 ms on
  `m7i.metal-24xl` (Intel), 4.31 ms instead of 4.55 ms on `c8a.metal-24xl` (AMD), and 3.88 ms
  instead of 4.20 ms on `c7g.metal` (Graviton3).

**Guests and devices**

- x86-64 guests also boot from [unified kernel
  images](https://github.com/konradasb/kiln/blob/main/docs/guest-distributions.md#unified-kernel-images).
  On both architectures, Kiln uses the initramfs and the command line in the file.
- `kiln kernel decompress` decompresses an aarch64 kernel once, for a faster boot.
- An aarch64 kernel whose page size the processor does not support is refused with `KILN-E0409`.
  Before, it stopped without a message.
- PCI devices of the host can have 64-bit BARs above the RAM in a VM with UEFI firmware.
- The rate limit of a pmem device can change while the VM runs.
- A vhost-user network card can have up to 32 queue pairs.
- Without vhost-net, a guest sends more TCP data to the host: 72.8 Gbit/s instead of 69.4 Gbit/s on
  `c8a.metal-24xl`.
- Programs in a guest use many small files in a shared directory faster: a shell reads 2,000 files
  in 0.78 s instead of 0.86 s, and creates them in 0.96 s instead of 1.04 s (medians of 23 boots, 1
  vCPU, files on a tmpfs, Intel Pentium J5040).

**Container images**

- `kiln run --detach` and `kiln create` keep a terminal or an input for `kiln attach` with `-t` and
  `-i`.
- An interrupted download continues in the next command. Kiln keeps incomplete layers for 24 hours,
  and at most 8 GiB of them.
- Images with gzip layers are converted faster: `golang:1.27` in 1.35 s instead of 1.82 s, and
  `python:3.13` in 1.65 s instead of 2.39 s, in a Linux VM on an Apple M4. Guests find files in
  large directories without a search of the whole directory.
- `kiln` names the equivalent of a Docker command or option that it does not have.

**Commands, API and SDKs**

- The commands and all SDKs connect to VMs behind a gateway with an [access
  token](https://github.com/konradasb/kiln/blob/main/docs/remote-access.md#access-tokens).
  `KILN-E1005` means that the gateway refused it.
- The commands accept the path of an API socket in place of a name, for [jailed
  VMs](https://github.com/konradasb/kiln/blob/main/docs/operations.md#commands-for-jailed-vms).
- All SDKs can attach a debugger to a guest kernel, which only the Rust SDK could.
- The API has the version 1.4. The JSON Schema of the spec marks fields that refer to resources of
  the host with `x-kiln-host-resource`.
- `kiln run --net` returns earlier after the end of the guest: 63 ms instead of 98 ms after the last
  message of the kernel (medians of 34 runs, 256 MiB, Intel Pentium J5040, with other load on the
  host).

**Observability**

- New metrics: `kiln_vm_operations_total` counts snapshots, forks and migrations by result,
  `kiln_vm_process_responding` is 0 for a VM that does not respond, and others count the syncs of
  pmem devices. `kiln metrics --socket NAME=PATH` adds jailed VMs. VMs that do not respond delay
  `kiln metrics` by at most 8 s in total, instead of 30 s each.
- Traces show the parts of a request that adds or removes a device.
- The log of a VM contains a warning if the host has no Landlock.
- If the processor refuses to run an x86-64 vCPU (`KILN-E0901`), the log of the VM contains the state
  of this vCPU, and the error names the CPU of the host.
- `kiln doctor` also checks the swap space, the vulnerabilities of KVM and the kernel features for
  memory servers and working sets. It prints the permanent setting for each fix, and has the short
  option `-o`.

## Fixes

The items describe the errors in Kiln 1.0.1, unless they say what happens now.

**Loss of data**

- If the host could remove only some of the memory blocks that a guest returned at once, the guest
  lost data that it wrote to the removed blocks later.
- An incremental snapshot could lack writes to a disk, without an error, if an earlier snapshot
  without this disk had failed or was cancelled. Writes in flight when the guest driver violated the
  virtio protocol could be missing too.
- After a failed sync of an overlay, a raw disk or a pmem image, later snapshots and migrations
  succeeded although the disk lacked writes of the guest. They now fail. A snapshot or a migration
  that copies an overlay also fails if the host loses data of this overlay before the end of the
  copy, in a write in the background too.
- If the host lost writes to a raw disk while several flushes were in flight, in one queue or in
  several, only one of them failed. The guest took the success of the others as the proof that its
  data was durable. All of them now fail. The same applies to the writes of a guest driver without
  support for flushes, and to pmem images.
- After a failed flush of a raw disk or a pmem image, a stop of the VM succeeded without an error. It
  now reports `KILN-E0104`. A snapshot or a migration could succeed too if the file of the image was
  passed to Kiln.
- The overlay of a VM lacked the writes since the last flush of the guest if a resume, a reboot or a
  pause failed on the host, if another device was stuck, or if a memory or disk server did not
  respond at the end of the VM. A stop and `kiln device rm` now report writes that the host could
  not store, also if a flush of the guest has failed before.
- Two simultaneous forks of a background VM could record the wrong layers, with which the VMs
  started again without part of their data. A failed, cancelled or killed `kiln fork`, also of the
  SDKs, could delete an overlay with the latest writes of the parent.
- The error for a damaged or exchanged layer of a disk did not name the file. This includes the disks
  in a snapshot.
- `kiln fork` of a background VM that another client of the API had forked created children that
  could not start again. It now refuses such a VM.
- A fork of a VM whose memory server provides less than 2 MiB at once found zeros in place of pages
  that had not arrived.
- A power failure soon after a fork could leave a snapshot whose disk was older than its memory.
- After a crash of the host that followed a growth of a disk, its overlay could be too short, and
  could not be opened again. A crash could also remove the new file of `kiln disk merge` or
  `kiln disk convert`, or empty the initramfs in a snapshot.
- A crash or a killed `kiln disk convert` could leave a partial image with the name of the new file.
  The file now has a temporary name with the ending `.partial` until it is complete. `kiln disk
  merge` and `kiln kernel decompress` do the same.
- After a crash of the host, the memory dump of a VM on another host could be incomplete although
  the command had succeeded.
- `kiln migrate`, `kiln rm` and `kiln run` could delete the disk or the initramfs of another VM if
  hosts shared the image store or a new VM had the name of a removed one. `kiln migrate` deleted the
  overlay of the running VM if both hosts shared the store.
- `kiln image remove` could delete the disk of a stopped VM of another host or runtime directory.
  `kiln image` and `kiln run` deleted files of the user in the directory `KILN_IMAGES` whose names
  end with `.new` or begin with `partial-`.
- After the migration of a fork, another VM on the first host could open the base images of its
  disks for writes, although the parent and the other forks still used them.
- A vhost-user back end that did not respond in time could complete a write after the next back end
  had repeated it, and replace newer data of the guest. Except for network cards, Kiln now connects
  to the next one only after the old one has closed its connection.
- A damaged grain of a compressed VMDK image could be read as wrong data.

**Snapshots and restores**

- A snapshot of a VM with a shared directory, a resize of a disk with an overlay, or the end of a
  pause with closed vsock connections ended the VM with signal 31, unless its spec had
  `lifecycle.forkable` or `lifecycle.hotplug`.
- After a snapshot or a fork that failed with a timeout, a disk or network card with several queues
  could stop working. A shared directory was lost if its file server took longer than 5 s.
- A snapshot or a fork with `io_uring` paused the guest until all flushes of a disk were complete. A
  slow disk, or a memory server without a response, blocked the API of the VM.
- A change of the metadata or the network rules blocked the API of a restored VM while its guest sent
  a frame from memory that the memory server had not provided yet.
- A guest read zeros, or hung on x86-64, after the truncation of a file with its memory, such as a
  pmem image or a snapshot. The VM now ends with `KILN-E0517` or `KILN-E0505`.
- A restored x86-64 guest found its memory types (MTRRs) disabled, and could hang at its next boot.
  A restored aarch64 guest with a CPU profile that hides features ended at a reboot, and its time
  could advance by 20 s at once after a pause.
- A restore on a host with another TSC frequency set a time that was up to 2 ms too low per 100 days
  of host uptime on AMD processors.
- An x86-64 guest that was saved while it read the real-time clock could read another register, or a
  time whose parts did not match.
- A restored VM whose memory server failed while a device was added, or was killed while its server
  did not respond, could not be started again.
- `kiln snapshot create` of a `kiln run IMAGE` VM in the foreground lacked the initramfs, so a
  restored VM could not start again.
- `kiln snapshot merge` and restores took a time that grew with the square of the memory size. With
  snapshots on a tmpfs, a restore with `--load eager` takes 0.24 s instead of 17.6 s, and a merge
  0.41 s instead of 17.7 s (1 GiB of memory, 400 MiB of data and 2,000 changed places, Pentium
  J5040, Linux 6.12, median of 12 runs).
- A snapshot of a guest that rebooted at the same moment contained the new, empty guest. A snapshot
  of a guest that runs nested guests could contain a wrong address of a pending page fault. A crash
  dump could list hotplug memory that it did not contain.
- If two programs recorded the working set of a snapshot at the same time, the snapshot could
  contain an incomplete one.
- A failed snapshot or crash dump over the API left a copy of the memory in its files.

**Forks**

- A fork or a new disk could fail with `KILN-E0105` and "Invalid argument".
- A full file system during a fork made all later flushes of the VM and its children fail.
- An invalid message of one VM no longer ends the process that prepares the disks of its forks.
- Storage without a response delayed new disks and forks of all VMs of the same family.
- Ctrl-C or a kill of `kiln create`, `run --detach`, `start`, `fork` or `snapshot restore` could
  leave a VM that `kiln ps` did not list and whose name remained in use.

**Migration**

- The guest could run on both hosts: `kiln start` on the source started it again after an
  interrupted `kiln migrate`, or after a kill of the VM during the handover.
- A migration failed after 10 s if the VM had much unused memory, if a temporary overlay contained
  many GiB of zeros, if the guest changed its hotplug memory, or if the host had not yet written the
  data of shared disks. The guest could be paused for longer than `--max-pause`.
- The source stayed paused with `KILN-E0522` if the destination had ended before the release of the
  VM, or refused it with a long message.
- A VM whose migration had failed after its client had left could not be saved or migrated.
- `kiln migrate` reported a cancellation after Ctrl-C although the guest ran at the destination. It
  ignored Ctrl-C while the destination did not answer.
- The destination refuses a VM whose final state needs other host resources than those that it has
  checked.

**Devices and vCPUs**

- After a reboot, a guest always starts with only its first vCPU. Previously, another one could
  continue the code of the guest from before the reboot.
- On aarch64, a write to a read-only pmem device could end the VM. The process in the guest now gets
  `SIGBUS`.
- On aarch64, a pause or a snapshot ended a VM that waited for more than 5 s for a memory server.
- On aarch64 hosts whose kernel cannot limit CPU features, the field `address_bits` of a CPU profile
  had no effect. Such a VM now fails to start with `KILN-E0417`.
- A PCI device of the host lost its access to guest memory if the host refused to remove a memory
  block. The access now ends exactly with the removal of a block, and at a reboot.
- Several PCI devices of one IOMMU group, such as a graphics card and its audio function, were
  refused without `/dev/iommu`.
- A vhost-user network card whose back end offers a control queue, such as one of DPDK, did not
  work.
- With `on_timeout = "stop"`, a stalled disk server did not stop a VM that had been started again.
  Its guest waited forever.
- Some dynamic VHD images took very long to open. Discards on a disk with very fragmented layers
  could make a snapshot fail with `KILN-E0903`.
- Devices of `kiln device add` got a new MAC address, or were missing, after the next start of the
  VM. Several simultaneous commands could choose the same ID.
- A disk or network card did not recover from a lack of open files on the host until a reboot.
- A removal of a device that was busy during a reboot was lost, and its files stayed locked.
- The data after `.tbss` in an ELF kernel was missing in the memory of the guest.
- If `kiln resize --cpus` lowered and raised the number of vCPUs, the guest could lose a vCPU until
  its restart. `kiln reclaim` could block the API for several seconds, or fail if the guest had
  unplugged memory.
- In GDB, a guest continued after Ctrl-C if it reached one of its own breakpoints at the same
  moment, and lost some debug exceptions when a debugger detached. On aarch64, a single step in the
  exception vectors of the guest changed the interrupt mask of the interrupted code.

**Networks and vsock**

- `kiln update` applies several `--net` flags for one card together. Previously, only the last one
  had an effect.
- `kiln start` keeps the changes of `kiln update`, `kiln resize` and `kiln balloon`, such as a
  shorter `reach`. Only the memory size at the start remains the original one.
- After a pause of more than an hour, a restored guest had to look up the permitted names again.
- A guest with an initramfs got no address by DHCP on a userspace network with `reach`. Datagrams
  above the MTU were dropped with an entry such as `udp:10.0.0.0/8`.
- Tap devices with `multi_queue` were refused before Linux 6.10, such as on Ubuntu 24.04.
- vhost-net could fail with "Out of memory" after a signal, and could use buffers again if the
  kernel refused the second queue.
- The start of a VM waited forever for a stopped passt process, or for one that hangs at its start.
- A vsock connection whose host program had closed its socket before the guest answered kept its
  place. After 1,024 of them, for example from health checks of a guest that hangs, the VM refused
  all connections until its restart.
- After the host had created 65,535 network interfaces, a VM on an automatic network could receive
  the address of a running VM, and the host did not reach the new one.
- Packets from a VM on an automatic network to another such VM are dropped before the packet rules of
  the host apply to them.
- A host can have several thousand VMs on networks that Kiln creates, after the administrator has
  created [one
  rule](https://github.com/konradasb/kiln/blob/main/docs/operations.md#more-than-1000-networks) for
  all of them. Without this rule, the limit is still about 1,000, and the error names the cause.
- Kiln adds no packet filters to the host any more. The packets of other programs therefore pass
  fewer rules on hosts with many VMs.
- A VM on a network that Kiln creates can use at most [an eighth of the connection
  table](https://github.com/konradasb/kiln/blob/main/docs/networks.md#limit-of-connections) of the
  host, which is 32,768 connections on most hosts.
- An active VM on such a network occupies one dynamic ARP entry of the host instead of three.
- Kiln logs a warning if the tap device of a running VM is removed or disabled on the host.
  Previously, the guest lost its network without a message.
- The warning about a guest without a name server names the cause correctly on a host that has only
  IPv6 name servers.
- vsock connections lost the last data of a host program that closed its socket early, or stayed
  open after a restore. Host programs that sent no complete request blocked further connections.

**Shared directories**

- A guest that kept thousands of removed files open could find a new file in place of one of them, if
  the file system of the host had used the inode number again.
- A restored guest gets `ESTALE` for an open file that the host has replaced, and no longer uses the
  new file. It keeps access to open files that were renamed or had several names.
- `chmod` refuses every mode with a set-user-ID or set-group-ID bit, and works on deleted and
  write-only files.
- A snapshot failed if the guest had looked up about 700,000 files in each of four directories.
- A program that kept a file open during an exit of the file server could write to another file
  after a restore.

**Container images**

- A program did not start if its user could not enter the working directory, such as `/root`. Images
  whose `/etc`, `/run` or `/tmp` is a link to a missing directory did not boot.
- Layers with sparse files, original tar headers, or millions of short names could be converted with
  wrong names or fail.
- A guest whose processes continuously create new ones could delay the end of its VM forever.
- A registry that repeatedly sent the same data could keep a download running forever. Empty
  credentials prevented the download of public images. A limit of threads ended the command with a
  panic.
- `kiln image remove` and `kiln image pull` of the same image at the same time could fail or remove
  the disk of a new VM. `kiln image remove` failed on a full disk.

**Commands**

- `kiln run` and `kiln create` refused UEFI firmware without a kernel with `KILN-E0206`.
- A VM could not start directly after a kill of its previous process, because the host had not yet
  released its tap device or sockets.
- `kiln events` and `kiln logs --follow` could end while the VM was running. `kiln ps` and
  `kiln inspect` could show the exit code of an earlier boot.
- `kiln stop` could kill guests before the end of their time limit if a VM was busy or another one
  did not respond.
- The process of a VM blocked if nobody read its log or console, as in `kiln run … | less`. SIGTERM
  then had no effect. The console log ended after a full file system.
- `kiln exec`, `kiln console`, `kiln run IMAGE`, `kiln logs --follow`, `kiln forward`, `kiln ps` and
  `kiln rm` could wait forever for a process, a terminal or a pipe that did not respond.
- After the termination of `kiln exec`, processes that ignore SIGTERM and background jobs of a shell
  continued.
- `kiln dump` with the URL of a remote VM always failed.
- In the destination of a copy into a guest, the agent [checks the owner of symbolic
  links](https://github.com/konradasb/kiln/blob/main/docs/guest-agent.md#security).
- `kiln cp` and the SDKs refuse a symbolic link in place of a copied file, copy only files of the
  copied directory, and report data that a network file system could not store.
- Text from a guest, a VM process or a snapshot is printed without control characters. Errors of the
  SDKs contain none either.
- `kiln fork --count` refuses more than 10,000 children before it creates the first one.
- `kiln snapshot inspect` showed a memory size above the maximum for a VM with a `memory.max`.
- `kiln logs --follow` printed nothing more after a truncation of the log, for example by
  `logrotate` with `copytruncate`. A console file with `serial.keep` exceeded its limit afterwards.
- A guest that caused warnings for months could fill the file system of Kiln's own log. Each place in
  the code now logs at most one message per hour after the first 1,000.
- At a shutdown, the host could stop its network before the VMs of `kiln@.service`. Files that the
  service creates are now readable only by its user.
- `kiln jail --root .` failed with `KILN-E0802`. A jail refused to start with device nodes from
  before a reboot.
- An empty path, such as in `--disk "$DISK"` without a value of the variable, meant the current
  directory. It is an error that names the field.
- The record of a VM kept the original layers after a kill of `kiln disk merge --vm`, or if the VM
  took more than 30 s to replace them. Without these files, the VM could not start again.
- `kiln rm` of the last child of a fork could remove the files of a new VM with the name of the
  parent. `kiln device add` left the overlay of a disk for which the VM had no free PCI slot.
- Ctrl-C had no effect while `kiln fork --count N` created the names. `kiln relay` could wait
  forever for its connection.
- After a migration with an unknown outcome, the advice of `kiln start` and `kiln stop` could lead
  to a second copy of the guest. They now say to check the destination first.
- `kiln rm` failed for a VM with a damaged record in the runtime directory. It now removes the VM, and
  other commands name the damaged file and the fix.
- `kiln fork` did not report a VM that stayed paused after the failure of a child. Of two flags
  `--net` for the same network card, it ignored the first. They are now an error.
- `kiln create` could fail if another command removed a VM with the same name at the same time.
- The errors for existing outputs, missing disks, refused disk sizes, invalid device IDs and
  processes without a VM name the cause and a fix.

**API, remote access and observability**

- Clients that send or read nothing could block the API socket and `kiln expose` for all others.
  `kiln expose` could lose the last response, and used a whole CPU at the limit of open files.
- Requests that Kiln refuses early reported a lost connection instead of the error.
- Commands and SDKs failed if the first address of a remote host did not answer.
- One invalid line of a VM made Prometheus refuse the output of `kiln metrics`. Each VM without a
  response delayed it by 30 s.
- The trace exporter lost all spans if the first address of the collector did not answer.
- The memory of a VM process grew by about 19 bytes for each pause, and without a limit if a
  debugger did not read.

**SDKs**

- All: an aborted or failed `fork`, `addDisk` or `launch` could remove the VM, socket or overlay of
  another program. `kill` did not end a VM behind a wrapper such as `sudo`.
- All: time limits did not apply to the lookup of a host name, to waits for a removal, or to a
  process that did not respond. The last input of a closed remote connection could be lost.
- All: errors of the guest agent contain no control characters, which could reach a terminal.
- Go, Python and TypeScript: a wait for the end of a VM could fail instead of returning the reason.
  IDs with `/` or `?` selected another path. PCI addresses with uppercase digits were not found. On
  macOS, `SIGCONT` stopped a command.
- Go: `Cmd.Wait` waited forever after a failed `Start`, and ignored a failed read of `Stdin`. `Fork`
  refused relative paths, and a cancelled fork left children running.
- Python: `create_networks` and `Command.close` could hang. A failed read of `stdin` was ignored.
- TypeScript: a request with both `signal` and `timeoutMs` could wait forever, and so could a
  command after the destruction of `stdin`. An abort could kill the process group of the caller. The
  TLS handshake lacked the name of the host (SNI).
- Go: if the host lost writes to the cache file of a disk server, guests read zeros or old data. The
  library now [ends the connections](https://github.com/konradasb/kiln/blob/main/docs/disk-server-protocol.md#restarts-and-errors)
  with the image, and refuses new ones. `SnapshotMemory` checks the size of the map of changed pages
  before it reads the map.
- Rust: an input of more than 64 KiB failed. On macOS, the SDK and the commands could wait forever
  for the end of a connection, and failed with a time limit of more than 24 days.
