<!--
The changes since the latest release. A change that users notice adds a list item here, in the same
pull request. CHANGELOG.md and the website do not contain this file. Links must be absolute, because
the release page on GitHub shows this text.
-->

## Changes

- VMs of `kiln run --detach` still exist after a restart of the host. `kiln ps` lists them as
  stopped, and `kiln start` boots them again. See [restart of the
  host](https://github.com/konradasb/kiln/blob/main/docs/operations.md#restart-of-the-host).
- `kiln attach` attaches the terminal to the program of a background VM from a container image, and
  Ctrl-] detaches without ending the program. `kiln run --detach` and `kiln create` keep a terminal
  or an input for it with `-t` and `-i`. VMs that were created by Kiln 1.0 do not support the
  command. See [background
  programs](https://github.com/konradasb/kiln/blob/main/docs/oci-images.md#background-programs).
- `kiln snapshot inspect` prints the CPU features that a host needs to restore the snapshot, and has
  a text output with `--output table`. `kiln cpu check` also accepts a snapshot, and names the
  features that this host lacks. See [requirements of a
  snapshot](https://github.com/konradasb/kiln/blob/main/docs/cpu-profiles.md#requirements-of-a-snapshot).
- `kiln run` boots aarch64 Linux guests on a Mac with Apple silicon and macOS 26, through
  Hypervisor.framework. A sandbox profile confines the process of the VM. With gvproxy 0.9.0 or
  later, `--net backend=user` gives a guest access to the internet and publishes its ports, without
  root. `--share` shares directories of the Mac, and `kiln run IMAGE` starts container images for
  arm64. Snapshots, incremental snapshots, restores, live migration, forks, crash dumps and the
  export of traces work as on Linux. Other kinds of network require Linux. See [VMs on a
  Mac](https://github.com/konradasb/kiln/blob/main/docs/macos.md).
- `kiln kernel decompress` writes the uncompressed kernel of an aarch64 distribution to a new file,
  on any host. A VM boots faster from this file, because Kiln decompresses a compressed kernel at
  each boot. See [decompression of a
  kernel](https://github.com/konradasb/kiln/blob/main/docs/guest-distributions.md#decompression-of-a-kernel).
- Kiln boots unified kernel images on x86-64 too, and uses the initramfs and the command line in the
  file on both architectures. `--initramfs` and `--arguments` replace them, and `--extra-arguments`
  are added. Previously, an aarch64 guest received only the kernel of the file. A VM from a
  container image still uses only the kernel. See [unified kernel
  images](https://github.com/konradasb/kiln/blob/main/docs/guest-distributions.md#unified-kernel-images).
- PCI devices of the host can have 64-bit BARs above the RAM in a VM with UEFI firmware. Previously,
  the BARs of all devices had to fit into 480 MiB. The VM must not have `memory.max`, a pmem device
  or `lifecycle.hotplug`. See [limits of PCI
  passthrough](https://github.com/konradasb/kiln/blob/main/docs/pci-passthrough.md#limits).
- Traces show the parts of a request that adds or removes a device of a running VM: the creation of
  the device on the host, its connection to the guest, and the request to release it. See
  [spans](https://github.com/konradasb/kiln/blob/main/docs/tracing.md#spans).
- The rate limit of a pmem device can change while the VM runs, for example with `kiln update web
  --set pmem.pmem0.rate_limit.operations=100`. New metrics count the syncs of its image. See [rate
  limit and
  metrics](https://github.com/konradasb/kiln/blob/main/docs/pmem.md#rate-limit-and-metrics).
- A new Rust crate,
  [`kiln-content-server`](https://github.com/konradasb/kiln/blob/main/crates/kiln-content-server/README.md),
  is a library for memory servers and disk servers. It has the features of the Go libraries.
- A program with several threads that uses the crates `kiln-vmm`, `kiln-block` or `kiln-file-server`
  must call `allow_forks_with_threads` before it starts a file server or a ring server, which are
  forks of the program. Shared directories, hotplug and live forks need these servers. Without the
  call, their start now returns an error. Before, a server could wait forever if the allocator of
  the program did not support forks.
- A memory server can be restarted while VMs still load their memory. Threads of the guest that need
  missing memory wait for the next server, up to `--memory-timeout`. This requires version 2 of the
  protocol, which the server selects. Servers of version 1 work as before, and new servers also work
  with Kiln 1.0. In the libraries, set `Memory.Identity` (Go) or call `Memory::with_identity`
  (Rust). See [restarts of memory
  servers](https://github.com/konradasb/kiln/blob/main/docs/memory-server-protocol.md#restarts).
- Full snapshots of forked VMs skip unused memory, if the host has no swap space. For a guest with
  512 MiB in a Linux VM on an Apple M4, a snapshot takes 13.9 ms instead of 37.8 ms.
- `kiln run --net` returns earlier after the end of the guest: 63 ms instead of 98 ms after the last
  message of the kernel (medians of 34 runs, 256 MiB, Intel Pentium J5040, with other load on the
  host).
- Programs in a guest use many small files in a shared directory faster: a shell reads 2,000 files
  in 0.78 s instead of 0.86 s, and creates them in 0.96 s instead of 1.04 s (medians of 23 boots, 1
  vCPU, files on a tmpfs, Intel Pentium J5040).
- Reads of a disk with an overlay are faster if small blocks of the overlay and of its base
  alternate and are not in the page cache of the host: 80 MiB/s instead of 39 MiB/s for blocks of 4
  KiB (sequential reads of 128 KiB one at a time, medians of 4 boots, SATA SSD).
- A restored guest answers earlier after the start of its process: 4.49 ms instead of 4.95 ms on an
  AWS `m7i.metal-24xl` host (Intel), 4.31 ms instead of 4.55 ms on `c8a.metal-24xl` (AMD), and
  3.88 ms instead of 4.20 ms on `c7g.metal` (Graviton3). `kiln serve` opens its API socket before it
  prepares a VM.
- With vhost-net, a TCP request and its response take 37 µs instead of 48 µs on an Intel Pentium
  J5040. The kernel thread polls for up to 20 µs before it sleeps, and can therefore occupy up to
  one CPU of the host while a guest exchanges small messages without a pause.
- If the host kernel refuses the second queue of a network card with vhost-net, Kiln continues after
  the frames that the kernel has already transferred. Previously, Kiln used their buffers again.
- Without vhost-net, a guest sends more TCP data to the host: 72.8 Gbit/s instead of 69.4 Gbit/s on
  `c8a.metal-24xl`.
- A snapshot with disks can be restored in a jail from open files that the client passes. Overlays,
  layers and the directory of a `temporary_overlay` can be passed too, and `/dev/fd/N/NAME` is a
  layer in an open directory. A restore from a passed directory also accepts a persistent overlay.
  See [file descriptors in place of
  paths](https://github.com/konradasb/kiln/blob/main/docs/INTERFACE.md#file-descriptors-in-place-of-paths).
- `kiln disk merge --vm` also merges the layers from temporary overlays, which have no path.
  Previously, a VM with a temporary overlay could be forked at most 16 times with writes in between.
  The API operation is `mergeUnlistedLayers`. Without `--disk`, the command now refuses a running VM
  with several disks that have a temporary overlay or several layers. See [merge of temporary
  overlays](https://github.com/konradasb/kiln/blob/main/docs/forks.md#merge-of-temporary-overlays).
- The threads of a VM that runs as root without a jail keep only the capability `CAP_IPC_LOCK`, and
  `CAP_DAC_OVERRIDE` where they remove or connect to Unix sockets.
- The system call filter forbids Multipath TCP.
- The servers of the Go packages `memoryserver` and `diskserver` pass files to VMs for reading only.
  `diskserver` removes the write permissions of the group and of other users from the cache file. A
  panic in a function of the caller ends one connection, not the server. The window of a memory
  server is at most 64 offers, and a memory has at most 67,108,864 chunks.
- A process can have at most 256 connections to a server of the Go packages `memoryserver` and
  `diskserver`. If your program opens the connections of more VMs, increase
  `ConnectionsPerProcess`. The servers log at most one message a minute about each kind of failure:
  refused connections, failed ones, and a lack of resources to accept them. The message contains the
  last error and the number of omitted ones. The VMs that share a disk image take turns, so that one
  VM with many requests does not delay the others.
- `kiln run` and `kiln image` convert images with gzip layers faster: `golang:1.27` in 1.35 s
  instead of 1.82 s, and `python:3.13` in 1.65 s instead of 2.39 s, in a Linux VM on an Apple M4.
- An archive of `docker save` can contain at most 1,000 images, and at most 32 MiB of paths and link
  targets.
- The commands and all SDKs can connect to VMs behind a gateway, with an access token instead of a
  client certificate, and with a URL such as `https://gateway.example/team/v1/vms/web`. The new
  error code `KILN-E1005` means that the gateway refused the token. See [access
  tokens](https://github.com/konradasb/kiln/blob/main/docs/remote-access.md#access-tokens).
- A disk with a disk server can be added to a running VM, with `kiln device add` and all SDKs. The
  request `AddDisk` of the API has a new field for it, `server_directory`. See [adding a
  disk](https://github.com/konradasb/kiln/blob/main/docs/hotplug.md#adding-a-disk).
- With `lifecycle.panic_snapshot`, Kiln creates a snapshot when the guest kernel panics, before the
  guest can reset the machine. The panicked guest can be restored and examined, for example with
  `kiln dump` or a debugger. See [snapshots at a
  panic](https://github.com/konradasb/kiln/blob/main/docs/snapshots.md#snapshots-at-a-panic).
- A disk with `direct_io = true` bypasses the page cache of the host, for predictable memory use and
  latency on hosts with many VMs. The option applies to the image, the overlay and the layers, and
  accepts requests of the guest with any alignment. See [direct
  I/O](https://github.com/konradasb/kiln/blob/main/docs/disks.md#direct-io).
- With `vhost = true`, the host kernel also serves the network card of a forked VM. `kiln fork` and
  the SDKs open `/dev/vhost-net` for each child. If they cannot, Kiln serves the card itself, as
  before. A child that the kernel serves has no `kiln_network` metrics, and needs two files for each
  queue pair of the card, so a program with an SDK can fork fewer children with one request. The
  networks of a fork request in the API have the new field `vhost`, from version 1.4 of the API. If
  the process of the VM is still from Kiln 1.0, Kiln serves the cards of its children itself. See
  [vhost-net](https://github.com/konradasb/kiln/blob/main/docs/networks.md#vhost-net).
- A network card with `vhost = true` can be added to a running VM, with `kiln device add` and all
  SDKs. The request `AddNetwork` of the API has the new field `vhost`.
- A shared directory can be added to a running VM with `lifecycle.hotplug`, and removed from it,
  with `kiln device add --share`, `kiln device rm` and all SDKs. New are the API operations
  `addShare` and `removeShare`, the events `share-added` and `share-removed`, and the feature
  `share.hotplug`. A VM with `lifecycle.hotplug` has another idle process for this. See [adding a
  shared
  directory](https://github.com/konradasb/kiln/blob/main/docs/hotplug.md#adding-a-shared-directory).
- A pmem device can be added to a running VM with `lifecycle.hotplug`, and removed from it, with
  `kiln device add --pmem`, `kiln device rm` and all SDKs. New are the API operations `addPmem` and
  `removePmem`, the events `pmem-added` and `pmem-removed`, and the feature `pmem.hotplug`. See
  [adding a pmem
  device](https://github.com/konradasb/kiln/blob/main/docs/hotplug.md#adding-a-pmem-device).
- A vhost-user network card can have up to 32 queue pairs, with `queues` in the spec. Kiln serves
  the control queue itself. See [vhost-user
  devices](https://github.com/konradasb/kiln/blob/main/docs/vhost-user.md#configuration).
- A vhost-user device can be added to a running VM with `lifecycle.hotplug` and the new field
  `memory.shared`, and removed from it, with `kiln device add --vhost-user`, `kiln device rm` and
  all SDKs. New are the API operations `addVhostUser` and `removeVhostUser`, the events
  `vhost-user-added` and `vhost-user-removed`, and the feature `vhost-user.hotplug`. See [adding a
  vhost-user
  device](https://github.com/konradasb/kiln/blob/main/docs/hotplug.md#adding-a-vhost-user-device).
- A live migration can copy the persistent overlay of a disk to the destination, which then needs
  only the image and the layers of the disk: `kiln migrate --copy-overlay disk0`, and all SDKs. The
  overlay is copied while the guest runs, and `--max-pause` includes the rest. The API request
  `migrateVm` has the new field `copy_overlays`, from version 1.4 of the API. Both hosts need this
  version of Kiln. See [copied
  overlays](https://github.com/konradasb/kiln/blob/main/docs/migration.md#copied-overlays).
- A VM with vhost-user devices can have `memory.max`, and its back ends can use the images of
  writable pmem devices as buffers. See the
  [limits](https://github.com/konradasb/kiln/blob/main/docs/vhost-user.md#limits).
- With vhost-user back ends that can log their writes to the guest memory, the guest runs while a
  snapshot copies its memory. Such VMs also support `memory.track_changes`, `kiln reclaim` and
  `kiln migrate`. See [write
  log](https://github.com/konradasb/kiln/blob/main/docs/vhost-user.md#write-log).
- VMs with vhost-user devices of all types can be saved, restored and migrated, if the back end can
  save its state, such as `virtiofsd`. Previously, this was limited to disks, network cards and
  entropy sources. See
  [snapshots](https://github.com/konradasb/kiln/blob/main/docs/vhost-user.md#snapshots).
- `lifecycle.deadline` in the spec pauses or kills a VM after a time, unless a client extends the
  deadline before. The process of the VM enforces it without any client. New are the event
  `deadline-passed`, the stop reason `deadline` and the error code `KILN-E0316`. See
  [deadlines](https://github.com/konradasb/kiln/blob/main/docs/deadlines.md).
- Snapshots have the format 4, which Kiln 1.0 cannot read. Snapshots of Kiln 1.0 can still be
  restored.
- Converted container images contain hash indexes for directories with more than one block, so the
  guest no longer searches all blocks of a large directory for a file. The disks have the version 2
  of their format. Existing disks remain in use, until `kiln image pull` or `kiln image import`
  creates a new one for new VMs. See [stored
  images](https://github.com/konradasb/kiln/blob/main/docs/oci-images.md#stored-images).
- The disks in a snapshot can come from a disk server, with `kiln snapshot restore --disk-server
  SOCKET` or `snapshot.disk_server` in the API. The guest starts before the files of its disks are
  on the host. A disk server can also provide the `layers` of a disk, with the new field
  `layer_server`. The protocol of disk servers is unchanged. See [disks from a
  server](https://github.com/konradasb/kiln/blob/main/docs/snapshots.md#disks-from-a-server).
- The SDKs for Go, Python and TypeScript can attach a debugger to the kernel of a guest, as the Rust
  SDK can: `Client.Debugger` in Go and `Client.debugger` in the others return a connection with the
  remote protocol of GDB. See
  [debugging](https://github.com/konradasb/kiln/blob/main/docs/debugging.md#api).
- `kiln image pull` and `kiln run` continue the interrupted download of an earlier command, and
  request only the missing parts of the layers. Kiln keeps incomplete layers for 24 hours, and at
  most 8 GiB of them. See
  [registries](https://github.com/konradasb/kiln/blob/main/docs/oci-images.md#registries).
- `kiln logs --follow` learns of the end of a VM from its events, and no longer requests the state
  of the VM ten times a second.
- A migration to a host that cannot provide the counter frequency of the guest fails before the
  memory is copied. Previously, it failed after the copy. If one side is Kiln 1.0, this is still the
  case. See [requirements of a
  migration](https://github.com/konradasb/kiln/blob/main/docs/migration.md#requirements).
- A restore accepts an open file in place of each file of a snapshot, with `files` in the API and
  the SDKs, and `kiln snapshot restore --file`. The user of the VM process then needs no permission
  to read the snapshot. See [restores from open
  files](https://github.com/konradasb/kiln/blob/main/docs/snapshots.md#restores-from-open-files).
- The [JSON Schema](https://github.com/konradasb/kiln/blob/main/docs/vm.schema.json) of the VM spec
  marks the fields that refer to resources of the host with the key `x-kiln-host-resource`. In the
  Rust SDK, `VmSpec::host_resources` returns the resources that a VM needs. See [the
  spec](https://github.com/konradasb/kiln/blob/main/docs/INTERFACE.md#the-spec).
- `kiln doctor` reports whether the kernel is too old to record the working set of a VM, or to
  provide the memory of a VM from a memory server. Previously, only the failed command showed it.
  See [host
  kernels](https://github.com/konradasb/kiln/blob/main/docs/versions-and-support.md#host-kernels).
- `kiln` names the equivalent of a command or an option of Docker that it does not have, such as
  `kiln image pull` for `kiln pull` and `--net ports=8080:80` for `-p 8080:80`. See [options of the
  program](https://github.com/konradasb/kiln/blob/main/docs/oci-images.md#options-of-the-program).
- In all SDKs, a fork creates a new overlay beside the previous one only if that file is an overlay
  that the program can read. Otherwise, specify the location, for example in `Child::disks` and
  `ForkOptions::overlays` of the Rust SDK.
- The process of a VM keeps only the environment variables that it needs, such as `PATH`, `HOME` and
  `XDG_RUNTIME_DIR`. It overwrites all others before the guest starts. Only the trace exporter reads
  the headers in `OTEL_EXPORTER_OTLP_HEADERS`. See [decision
  0277](https://github.com/konradasb/kiln/blob/main/docs/decisions/0277-environment-of-vm-processes.md).

## Fixes

- On a Mac, a program without the entitlement for VMs fails with `KILN-E0101`. Before, the code was
  `KILN-E0104`, which describes a lack of memory and other resources.
- `kiln migrate` keeps the data of a VM from a container image if the destination uses it.
  Previously, it deleted the overlay of the running VM if both hosts shared the image store.
- `kiln logs --follow` ends when nobody reads its output any more. Previously, it continued until
  the next output of the guest, for example on a host after the end of an SSH session.
- A snapshot of a running VM whose files fill the disk leaves these files empty, as documented.
  Previously, they kept the part of the memory that was written while the guest ran. `kiln snapshot
  create` always removed them, but clients of the API had to do so themselves.
- `kiln run` and `kiln create` accept a VM with UEFI firmware. Previously, they required a kernel or
  a container image, and `kiln run --firmware` failed with `KILN-E0206`.
- TypeScript SDK: a request with both `signal` and the `timeoutMs` of the client could lose its time
  limit, and then wait without an end.
- SIGTERM and Ctrl-] end `kiln console` and `kiln exec` even if the terminal or the reader of a pipe
  accepts no output. Previously, the command waited until it could print. The same applies to Ctrl-]
  and the second SIGTERM for `kiln run IMAGE`, whose program receives the first one.
- `kiln rm` removes the data of a VM from a container image even if `KILN_IMAGES` has another value
  than at the creation of the VM. `kiln start`, `kiln fork` and `kiln snapshot create` also use the
  original directory.
- `kiln snapshot restore` creates the overlay and the initramfs of a VM from a container image in
  the image store of the current user, even if the original VM belongs to another store. Previously,
  the restored VM used the paths of the original VM. The same applies to the temporary overlay of a
  VM that ran in the foreground.
- A fork, or a new disk for a running VM, could fail with `KILN-E0105` and "Invalid argument".
- With `io_uring`, a fork or a snapshot no longer waits for open flushes of a disk with an overlay.
  Previously, the guest was paused until the storage had finished, and the request failed with
  `KILN-E0903` after 5 s.
- On aarch64, a pause, a snapshot, a fork or a new device ended a VM that waited for more than 5 s
  for a memory server. The request now waits up to the `timeout_ms` of the server, and the VM
  answers other requests in the meantime.
- On x86-64, a guest hung if a file that is mapped as its memory was truncated, such as the image of
  a pmem device or the memory of a snapshot. The VM now ends within about 5 s with `KILN-E0517` or
  `KILN-E0505`, except on network file systems and FUSE.
- A snapshot of a VM with a shared directory ended the VM with signal 31, unless its spec had
  `lifecycle.forkable` or `lifecycle.hotplug`.
- A resize of a disk with an overlay ended the VM with signal 31, unless its spec had
  `lifecycle.forkable` or `lifecycle.hotplug`.
- The end of a pause or a snapshot could end such a VM with signal 31 too, if a program in the guest
  had closed a vsock connection before the program on the host had received all its data.
- If the file server of a shared directory did not respond within 5 s to a snapshot or a fork, for
  example because of a slow network file system, the running guest lost the directory. The request
  still fails, but the guest keeps the directory.
- A snapshot of a VM with four or more shared directories failed if the guest had looked up very
  many files in each of them, about 700,000 with short names.
- If the host has replaced a file of a shared directory since the snapshot, a restored guest that
  had this file open gets `ESTALE`. Previously, it used the new file.
- A directory that was removed while a guest had it open stays open in a fork.
- The memory of a VM process grew by about 19 bytes for each pause and resume.
- The debug handler of the guest did not run for some debug exceptions if a debugger detached at the
  same time.
- A network card with a passed tap device could get the MTU of another device with the same name, if
  the tap device was in another network namespace.
- A jail replaces device nodes in its root directory that are left over from an earlier jail or from
  before a reboot of the host.
- The trace exporter lost all spans if the first address of the collector did not answer.
- Some dynamic VHD images took very long to open.
- If the host could remove only some of the memory blocks that a guest returned at once, the guest
  lost data that it wrote to the removed blocks later.
- After a snapshot, a fork or the removal of a device that failed with a timeout, a disk or network
  card with several queues could stop serving the guest.
- A VM that was killed or reached its deadline while its memory server did not respond could not be
  started again, and its overlays could lack writes that the guest had not flushed.
- A restored VM could not be started again if Kiln noticed the loss of its snapshot or memory server
  while it added or removed a device.
- `kiln run` and `kiln device add` waited without a limit for a passt process at the `socket` of a
  network card that did not accept connections, for example because it was stopped.
- A snapshot or a fork blocked the API of the VM if a synchronous request to a disk or a flush of a
  pmem image took longer than 5 s. It now fails with `KILN-E0903`, and the VM continues.
- A snapshot, a crash dump, a migration, a reclaim of free memory or a new pmem device or PCI device
  could block the API of a restored VM while its memory server did not respond.
- A PCI device that was attached while the guest returned a memory block could keep access to this
  memory of the host after the removal of the block.
- If the host kernel refuses to stop serving a network card with vhost-net, a snapshot or a fork
  fails with `KILN-E0903`. Previously, it could lack data that the card received at the same time.
- On x86_64, a restored VM could hang at its next boot if it was stopped while its first vCPU waited
  for memory that had not been loaded yet.
- If the host refused to remove a memory block of a guest with a passed-through PCI device, the
  device lost its access to the block, while the guest continued to use it.
- If the host could provide only some of the memory blocks that a guest requested at once, and then
  could not remove them, the guest did not learn that it had them.
- On aarch64, a write to a read-only pmem device could end the VM. Now such a write causes an
  external abort in the guest, which Linux reports to the process with `SIGBUS`. The same applies to
  other accesses that KVM cannot decode. See [writes to a read-only
  image](https://github.com/konradasb/kiln/blob/main/docs/pmem.md#writes-to-a-read-only-image).
- The guest detects a vhost-user network card whose back end offers a control queue, such as one of
  DPDK. Previously, the driver in the guest failed, because Kiln has no such queue for these cards.
- The destination of a migration refuses a VM whose final state needs other host resources, such as
  other files, than those that it has checked before the transfer. Previously, a faulty source could
  make the destination use files that it had not checked. The guest continues on the source.
- Kiln accepts tap devices with the flag `multi_queue` on hosts with a kernel before Linux 6.10,
  such as the kernel 6.8 of Ubuntu 24.04, as do forks with the Go and Python SDKs. Previously, they
  reported that the device had only one queue. These kernels do not report the flag.
- On hosts before Linux 6.4, a Kiln process that crashes ends even if its standard error is a full
  pipe. Previously, it waited for the reader of the pipe.
- If a host does not offer a virtio feature that the guest of a snapshot or of a migrated VM uses,
  the error now says so. Previously, it said that the state belongs to another device.
- A restored guest or a fork keeps its processor at a reboot. On aarch64, the reboot ended the VM if
  its spec had a CPU profile that hides features. On x86-64, the guest lost the microcode revision.
- An ELF kernel or firmware image can have at most 128 segments. Linux has about five.
- Go, Python and TypeScript SDKs: a wait for the end of a VM returns the reason of the stop even if
  the process of the VM ends at the same time. Previously, it could fail with a lost connection.
- TypeScript SDK: `addNetwork` closes the files of vhost-net that it has opened. Previously, they
  stayed open until the garbage collection.
- TypeScript SDK: a client of a remote VM sends the name of the host in the TLS handshake (SNI), as
  the other SDKs do. Load balancers that select the certificate or the server by name need it.
- Go SDK: `Client.Fork` accepts relative paths for the vsock sockets and the overlays of the
  children. Previously, Kiln refused them.
- Go SDK: if the response to a fork is invalid, `Client.Fork` ends the children and removes their
  files, as after a lost connection.
- Go SDK: `Client.RecordWorkingSet` adds the working set to the snapshot only once it is on the
  disk, and leaves no unfinished file after an error.
- Go SDK: `Cmd.Wait` returns the error of a command whose `Start` failed. Previously, it could wait
  without an end.
- Go, Python and TypeScript SDKs: if the connection to a remote VM breaks during a crash dump, the
  error is the one for a lost connection. In the Python SDK, the same applies to events from a
  gateway. Previously, it was an error of the HTTP library.
- TypeScript SDK: a cancelled removal of a device always rejects with the reason of the signal.
  Previously, it could reject with an `AbortError`.
- Go and Python SDKs: a fork or a new network card waits for up to 500 ms for a tap device that is
  in use, as Kiln does. Two programs that open a device with `multi_queue` at the same time no
  longer share it on hosts with Linux 6.10 or later.
- In a shared directory, `chmod` of a file refuses every mode with the set-user-ID or set-group-ID
  bit. Previously, it accepted the bit for a file that already had it on the host.
- In a shared directory, `fchmod` works on an open file that has been deleted, and `chmod` on a file
  that the user of Kiln can only write.
- A guest with more than 64 open files in a shared directory reads and writes the 64 that it used
  last without the file server. Previously, these were the 64 files that it opened last, so that all
  requests for an older file went through the file server.
- The creation, restore or fork of a VM with `vhost` could fail with `KILN-E0420` and the message
  "Out of memory", although memory was available, if a signal arrived while the host kernel started
  the thread of the network card.
- `kiln run IMAGE` fails if five attempts in a row to download a layer return no new data.
  Previously, a registry that repeatedly sent the same part of a layer could keep the download
  running without an end.
- A client of `kiln expose` receives the response if the VM refuses a request before the client has
  sent all of it. Previously, the connection could end without a response.
- `kiln expose` no longer resets the connection of a client that still sends data when the VM closes
  the connection. Previously, the client could lose the last response.
- `kiln expose` waits 100 ms after a failure to accept a client, for example at the limit of open
  files. Previously, it used a whole CPU until the failure ended.
- `kiln expose` closes the connection of a client that has disappeared even while the VM accepts no
  data from it. Previously, the client kept its place until the VM continued.
- At the limit of open files, the process of a VM waits between its attempts to accept API clients.
  If it closes the connection of a client that waits for a snapshot, it cancels the snapshot, and
  the next one can start.
- A damaged grain of a compressed VMDK image is always an error. Previously, some damaged grains were
  read as wrong data.
- A restore or a live migration of an x86-64 guest with `cpu.performance_counters` fails with
  `KILN-E0501` if the host has fewer performance counters. Previously, Kiln did not check this.
- The commands for a VM accept the path of its API socket in place of a name, such as `kiln exec
  /srv/kiln/web/run/api.sock -- uptime`. They thus work with jailed VMs and other VMs of `kiln serve
  --socket`. See [commands for jailed
  VMs](https://github.com/konradasb/kiln/blob/main/docs/operations.md#commands-for-jailed-vms).
- The CLI and the SDKs for Rust, Go and Python connect to a Unix socket only if the process has the
  user that owns the socket, unless this is root or the current user. They and the SDK for TypeScript
  follow a symbolic link in the path only if root or the current user controls the link. See [decision
  0275](https://github.com/konradasb/kiln/blob/main/docs/decisions/0275-commands-for-vms-at-an-api-socket.md).
- The packages install the systemd template `kiln@.service` for jailed VMs, and `kiln-metrics.timer`,
  which writes the metrics for the node exporter. Both are disabled. See
  [systemd](https://github.com/konradasb/kiln/blob/main/docs/operations.md#systemd) and [a timer for
  the node
  exporter](https://github.com/konradasb/kiln/blob/main/docs/metrics.md#a-timer-for-the-node-exporter).
- `kiln metrics --socket NAME=PATH` adds the metrics of a jailed VM, or of another VM of `kiln serve
  --socket`. See [a timer for the node
  exporter](https://github.com/konradasb/kiln/blob/main/docs/metrics.md#a-timer-for-the-node-exporter).
- The log of a background VM and of `kiln serve` contains the name of the VM also in the text format,
  such as `warn: web: …`. Programs that parse these lines should use `--log-format json`. See
  [logs](https://github.com/konradasb/kiln/blob/main/docs/tracing.md#logs).
- `kiln doctor` shows the swap space of a Linux host, and prints the permanent setting for each fix
  that the host would lose at its next restart. See
  [preparation](https://github.com/konradasb/kiln/blob/main/docs/operations.md#preparation).
- The new metric `kiln_vm_operations_total` counts completed, failed and cancelled snapshots, forks
  and migrations, and also crash dumps and snapshots at a panic of the guest. The new alert
  `KilnOperationFailed` reports failures, and the dashboard shows all results. The process of the VM
  logs the error. See [results of
  operations](https://github.com/konradasb/kiln/blob/main/docs/metrics.md#results-of-operations).
- The new metric `kiln_vm_process_responding` is 0 for a VM whose process does not respond to
  `kiln metrics`. Before, such a VM was missing in the output.
- New [alert rules](https://github.com/konradasb/kiln/blob/main/docs/monitoring.md#alerts) report
  VMs whose process does not respond, failed systemd services of VMs, and failed syncs of pmem
  devices.
- `kiln metrics` leaves out invalid lines, repeated samples, and samples with the name of another VM.
  Previously, one such line could make Prometheus refuse the metrics of all VMs. The types and
  descriptions of the metrics no longer depend on the VMs, and a VM can have at most 65,536 samples.
- A program on the host that connects to the vsock socket of a VM at its limit of open files is
  accepted as soon as a file is available. Previously, it could wait for the next program.
- The process of a VM raises its limit of open files to the hard limit of the host. Previously, it
  kept the soft limit, which is 1,024 in most distributions.
- The process of an ended VM exits after 5 s even if an API client does not read its responses.
  Previously, it waited until the client had disconnected.
- `kiln exec` and VMs from container images work if `/etc/passwd` or `/etc/group` contains bytes
  that are not UTF-8.
- If `kiln exec` is terminated, processes of its command that ignore SIGTERM are killed after 5 s,
  as documented. Previously, they continued if the first process of the command had ended.
- If `kiln exec` is terminated, the background jobs of an interactive shell receive SIGTERM and
  SIGKILL too. Previously, only the process group of the shell received these signals.
- The program of a VM from a container image receives all input of an attached client that
  disconnects directly after it has sent the input, even if the program reads slowly.
- If a guest has no `/dev/pts`, `kiln exec --terminal=always` names it as the cause. Previously, the
  error looked as if the guest lacked the program.
- A program on the host that connects to the vsock socket of a VM and ends within its request line
  no longer keeps its place until the driver of the guest is reset. Previously, 1,024 such programs
  prevented all further connections.
- A change of the registers of a vhost-user device, such as the size of a disk, reaches the guest
  also if the back end reports the change while the VM is paused or the driver starts the device.
- A response of the metadata service arrives if the VM is paused while the guest has no free receive
  buffers. Previously, the response could stall until the guest sent another packet.
- If the image of a pmem device is truncated while the VM runs, a disk or network request of the
  guest that uses a lost page as its buffer fails. Previously, the request could transfer zeros in
  the moment before the VM ended.
- If `kiln resize --cpus` lowers the number of vCPUs and raises it again directly afterwards, the
  guest gets back a vCPU that it releases in the meantime. Previously, the guest could be left
  without the vCPU until it was restarted.
- A disk with an overlay works after a crash of the host that followed a growth of the disk. In rare
  cases, the file of the overlay was too short. Reads of zeros that the guest had written beyond its
  end then failed, and the disk could not be opened again.
- An incremental snapshot and a migration include the sectors of writes that were in flight when the
  driver of the guest violated the virtio protocol. Previously, the copy could contain older data
  than the disk.
- The process that creates the `io_uring` instances of a VM and its forks never waits for a message
  of a single VM.
- A disk works again after a reset by the driver if the host could not start the disk before, for
  example because the process had too many open files. Previously, the disk stayed unusable until
  the end of the VM, and a snapshot of a disk with an overlay failed.
- A request to add a device to a running VM fails if the VM stops while the device is connected,
  for example because the host can no longer read the memory of a restored VM. Previously, the
  request succeeded.
- A crash dump or a snapshot that fails after the copy of the memory leaves empty files. Previously,
  the files kept the copy, which could fill the disk.
- The repair of huge pages after a fork no longer continues during the next fork.
- If the destination refuses a migration with an error message of more than about 3,500 characters,
  the source reports the start of the message, and the VM continues there. Previously, the source
  reported an interrupted migration, and could leave the VM paused.
- Commands that change the same background VM at the same time wait for each other. Previously, two
  simultaneous forks of a VM could record the wrong disk layers, with which the VMs started again
  without part of their data. A second `kiln start` could fail after 10 s or delete the VM that the
  first one had just started, and `kiln rm` could fail during `kiln start`.
- Ctrl-C during `kiln create`, `run --detach`, `start`, `fork` or `snapshot restore` leaves no
  process without a VM. Previously, the name of the VM could remain in use although no command found
  the VM, the children of a fork could run without being listed, and a forked VM could start again
  without its latest data.
- `kiln start` and `kiln rm` work for a VM whose previous `kiln start` was killed.
- `kiln rm` no longer deletes the files of a VM from a container image that another command is just
  creating with the name of a removed VM.
- If `kiln rm` finds data of a removed VM that it cannot delete, it still removes the other VMs.
- If `kiln fork` cannot resume the VM after several requests, it still prints the names of the
  children.
- If the disk is full during the creation of a VM from a container image, no incomplete files
  remain, and the error names the first cause.
- `kiln exec` and `kiln run IMAGE` exit with code 125 if they cannot write the output, for example
  because the disk is full. Previously, the exit code was 1, like that of a program.
- `kiln forward` ends about 1 s after Ctrl-C even if the VM process does not respond. Previously, the
  command could take 30 s.
- `kiln forward` continues if the host cannot accept another connection, for example at the limit of
  open files. Previously, the command ended, with all its connections.
- `kiln image remove` refuses to remove an image that a stopped VM uses as a pmem device.
- `kiln image spec` with invalid flags no longer leaves the file of `--write-initramfs`, which
  prevented the repetition of the command.
- If `kiln snapshot create` or `merge` cannot copy the initramfs of a VM from a container image, no
  incomplete snapshot remains.
- `kiln logs` names the cause for a process of `kiln serve --detach` without a VM.
- If `kiln migrate` cannot remove the VM on this host after the migration, it prints the name of the
  VM at the destination, and the error says that the migration has succeeded.
- If `kiln stop` cannot kill a VM after the time limit, the error contains the name of the VM.
- `kiln cp` with a source such as `.` or `web:/` says that the source has no name. Previously, the
  error said that the sender had sent an invalid file name.
- The manual pages keep the lines of lists. Previously, the items of a list were one paragraph.
- A client that follows the events of a VM on another host, for example after a migration, receives
  all events even if the clock of the first host was ahead. Previously, it received none until the
  clock of the second host had passed the number in `Last-Event-ID`.
- The API sends no body in the response to a `HEAD` request, and executes no request that follows
  one for a snapshot or crash dump as the response, because its end closes the connection.
- A restore with a busy memory server waits for the server also if the Kiln process is stopped and
  continued in the meantime, for example by a shell. Previously, it failed with "Interrupted system
  call".
- In `kiln fork` and the Rust SDK, a fork whose parent does not respond in time keeps the new
  overlays of the parent, even those that are still empty. Previously, the client removed an empty
  one that the parent could still use. The same applies to `AddDisk` in the Go SDK.
- The time limit and the cancellation of a client also apply while the accept queue of a VM process
  is full, for example because the process is stopped.
- `kiln device add` for a VM whose process does not exist leaves no new overlay behind.
- The error for a time limit of zero in the VM spec names the valid range, "an integer from 1 to
  4294967295", instead of "a nonzero u32".
- The trace exporter reports the status of a collector that refuses a large batch before its end,
  and does not send the batch again. Previously, the log contained "Broken pipe".
- A crash report contains no control characters outside ASCII, which some terminals interpret.
- A new disk of a running or forked VM can use `io_uring` even if the kernel interrupts the ring
  server while it returns the ring. Previously, the addition of the disk could fail with
  "Interrupted system call" in rare cases.
- The conversion of a container image with millions of short file names or nested directories stays
  within the memory limit of 1 GiB. Previously, it could use more.
- `kiln image list` shows the complete name of an image from a registry whose name starts with
  `docker.io`, such as `docker.io.example.com`. Previously, this start was missing.
- The download of a layer is complete with its last byte. Previously, `kiln image pull` could
  download the whole layer again if the connection failed right afterwards.
- A device with several workers continues after a snapshot that failed because the device did not
  stop in time. Previously, the device could stop working if one of its workers was blocked for
  longer than a second, for example by a memory server that did not respond.
- A snapshot of a running VM and a migration contain all writes of a vhost-user back end that did
  not respond in time and was replaced by a new one. Previously, writes shortly before the end of
  the old back end could be missing.
- A VM that was restored and then stayed paused for more than an hour can still reach the addresses
  of permitted names that it had looked up before the snapshot. Previously, it had to look up the
  names again. An address that has expired before a pause is no longer permitted after the pause.
- A network card with vhost-net works if the process has too many open files when the driver starts.
  Previously, the guest could receive no interrupts from the card, although Kiln served the card
  itself.
- After the migration of a fork, the base images of its disks stay locked for the parent and the
  other forks on the first host. Previously, another VM could open such an image for writes.
- With `on_timeout = "stop"`, a stalled disk server also stops a VM that was started again after
  such a stop. Previously, the reads of the guest waited forever.
- A change of the number of vCPUs returns an error if it ends the VM. Previously, it succeeded, and
  only the state of the VM showed the failure.
- A guest from a container image powers off at once, even if its processes continuously create new
  ones. Previously, such processes could delay the end of the VM without a limit.
- A container image whose `/etc`, `/run` or `/tmp` is a link to a missing directory starts.
  Previously, its guest did not boot.
- In the Go SDK, `Cmd.Wait` returns an error if a read of `Cmd.Stdin` failed and the command was
  successful otherwise, like the package `os/exec`. Previously, the command silently received an
  incomplete input.
- In the Go SDK, `ResizeMemory`, `ResizeVCPUs` and the functions that remove a device return if the
  VM no longer stores the event that they wait for. Previously, they waited until the end of their
  context.
- In the Go SDK, `CopyIn` accepts a directory below one whose name is not valid UTF-8. It refuses a
  link whose target is not valid UTF-8. Previously, the guest received a different target.
- In the Python SDK, `Command.wait` raises the error of a failed read of `stdin` if the command was
  successful otherwise. Previously, the command silently received an incomplete input, and a file in
  text mode left the command waiting for the end of its input.
- In the Python SDK, the time limits of `Client.wait` and of the methods that remove a device also
  apply if the process of the VM does not respond.
- In the Python SDK, a lost connection to a host that has disappeared raises a
  `ConnectionLostError`. Previously, it raised a `TimeoutError`, also without a time limit.
- The Python SDK connects to a remote host with an IPv6 and an IPv4 address if this host does not
  support IPv6.
- In the TypeScript SDK, an abort never ends other programs if the program `kiln` cannot be started.
  Previously, a call that creates networks and whose signal was already aborted could kill the
  process group of the caller.
- In the TypeScript SDK, `kiln relay` ends as soon as its request has ended. Previously, it could
  keep running after a time limit, and keep the Node.js process alive.
- In the TypeScript SDK, a request with files rejects with a `KilnError` that contains the cause if
  the process has too many open files. Previously, it rejected with a `TypeError`.
- In the TypeScript SDK, a command sees the end of its input if `Command.stdin` is destroyed, for
  example by `pipeline` after a failure of the source. Previously, the command waited forever.
- In the TypeScript SDK, the signal of `Agent.start` also applies while the request is sent.
- In the TypeScript SDK, a connection from `Agent.connect` cannot stall if the program reads at the
  moment in which the buffer becomes full.
- In the TypeScript SDK, `Agent.copyIn` refuses a link whose target is not valid UTF-8. Previously,
  the guest received a different target.
- The TypeScript SDK verifies the certificate of a remote host independently of the environment
  variable `NODE_TLS_REJECT_UNAUTHORIZED`.
- In the TypeScript SDK, `Client.create`, `Client.run` and `Client.restore` report an invalid
  argument by a rejected promise. Previously, they threw the error directly.
- The reclaim of free memory takes no longer if a large guest reports its free memory in many small
  ranges. Previously, the VM could answer no other request for several seconds.
- `kiln snapshot record` writes the working set into a new file, also if an earlier attempt was
  interrupted or the directory contains a link with the name of the temporary file.
- `kiln migrate` escapes control characters in the name of the VM that the destination reports, like
  the other commands.
- An invalid or withdrawn message of one VM no longer stops the process that creates the `io_uring`
  instances for all of its forks.
- If the host cannot open the new overlay of a disk for a running VM a second time, for example at
  the limit of open files, no overlay is left behind.
- `kiln disk merge --vm` leaves no merged file behind if the process of the VM ends before it has
  received the file.
- The process of a VM no longer blocks if the reader of its log accepts no output, as in
  `kiln run … 2>&1 | less`. Previously, the VM answered no requests, and SIGTERM had no effect. A
  message is dropped after half a second.
- A stalled reader of the console, as in `kiln run … | less`, no longer blocks the process at the
  end of the VM. Requests to stop or kill the VM and signals take effect, and the VM can start again
  in the same process. Previously, the process waited for the reader, and a new start failed. After
  an end by the guest itself, `kiln run` still waits until all output is read.
- `kiln disk merge --vm` for a stopped VM fails and removes the new file if another command has
  merged the same layers or removed the disk in the meantime. Previously, it reported success and
  left an unused file.
- If the guest releases a disk or a network card at the start of a fork or of the replacement of
  merged layers, Kiln assigns the files to the correct devices, or refuses the fork.
- A guest that releases several busy devices at once no longer keeps the VM from answering requests
  for several seconds.
- A discard on a disk with an overlay takes the same time if the layers below are very fragmented.
  Previously, such discards could delay a snapshot until it failed with `KILN-E0903`.
- A compressed aarch64 kernel that consists of several gzip or Zstandard files in a row is refused.
  Previously, the guest received only the first part of its kernel.
- The decoder for Zstandard accepts compressed Huffman weights of the maximum size of 127 bytes.
- `kiln` works if its parent process ignores `SIGCHLD`. Previously, commands that start passt or
  convert an image failed in this case with "No child processes".
- `kiln metrics` merges documents with a large number of metrics in a fraction of a second.
  Previously, one such document could delay the metrics of all VMs by minutes.
- The errors of tap devices and of overlays name the cause that the host reports, such as a missing
  permission or a full file system.
- In the Rust SDK, the time limit of a client also applies if the process of the VM sends its
  response without a pause.
- In the Rust SDK, the time limit of `Client::wait_for_removal` also applies if the process of the
  VM does not respond.
- In the Rust SDK, a lost connection to a host that has disappeared is an `Error::Interrupted`.
  Previously, it was an `Error::TimedOut`, also without a time limit.
- In the Rust SDK, a snapshot with `SnapshotDisks::Named` fails if the VM has no disk with one of
  the IDs, or if this disk has no overlay. Previously, the snapshot silently lacked the disk.
- In the Rust and Python SDKs, `create_networks` no longer waits forever if the program `kiln`
  prints more than 64 KiB of messages.
- In the Go SDK, `Client.Events` returns `ErrInterrupted` if the connection to a gateway breaks off
  within the events. Previously, the sequence ended as if the VM no longer existed.
- Empty credentials for a registry, such as those of a script with unset variables, no longer
  prevent the download of public images.
- `NO_PROXY` can contain an IPv6 address with brackets and a port, such as `[fd00::1]:5000`.
- An OCI image can contain a sparse file without any data, with an empty `GNU.sparse.map`.
- The conversion of an OCI image refuses an access control list with an unknown tag. Previously, the
  guest kernel denied all access to the file.
- `kiln stop` gives each guest its whole time for the shutdown, even if the process of the VM is
  busy, for example with a snapshot, when the command starts. Previously, this time counted, and the
  command could kill the guest immediately after its request.
- `kiln device rm` with several devices continues after a failure, and reports the failures of all
  devices. Previously, an unknown ID ended the command after it had requested the removal of the
  devices before it.
- While a guest is paused for its migration, a change of a rate limit, a network policy, the
  metadata, the deadline or a size is refused with `KILN-E0502`. Previously, the change succeeded,
  but the VM on the destination did not have it.
- A VM answers requests while the last writes to the overlay of a removed disk reach the storage.
  Previously, `kiln device rm` could block all other requests for as long as the storage needed.
- The overlay of a removed disk also has the last writes of the guest if the VM fails at the moment
  of the removal.
- `kiln device rm` and the SDKs report an error if the host cannot write the last writes of the guest
  to the overlay of a removed disk, for example because the storage is full. The new field
  `lost_writes` of the VM contains it. Previously, only the log did.
- `kiln ps` and `kiln rm` no longer wait forever for a process of `kiln serve --detach` that does
  not accept connections.
- If `kiln create`, `kiln run --detach` or `kiln snapshot restore` is killed before the VM exists,
  its process no longer remains in the background with the name of the VM.
- SIGTERM, SIGINT and SIGHUP end `kiln serve` while it waits for the data of a snapshot stream or a
  migration, or for the writer of a FIFO with a stream. Previously, a stalled stream prevented the
  end of the process.
- The errors of a snapshot, a migration or a balloon name the disk, the network card or the other
  device that caused them. Previously, some named only the kind of the device or its PCI slot.
- A restored guest can still access an open file of a shared directory that had several names (hard
  links), if the guest or the host had removed or renamed one of them before the snapshot, or the
  guest replaces one of them after the restore. Previously, the guest could receive `ESTALE`.
- If `kiln fork` fails and the VM remains paused, the command reports both. Previously, it reported
  only the failure of the fork.
- If `kiln snapshot create` cannot read the initramfs of a VM from a container image, it fails
  before it creates the snapshot. Previously, the command removed the snapshot afterwards, although
  the VM accepted only this snapshot as the parent of the next one.
- If the guest cannot run after `kiln snapshot restore`, the command removes the new VM. Previously,
  the VM remained and kept its name in use.
- A guest that changes its hotplug memory during a migration can be migrated. The guest
  changes its memory only after the migration. Previously, the migration failed at its end with
  `KILN-E0520`.
- `kiln reclaim` also succeeds if the guest has unplugged a part of the reported memory in the
  meantime. Previously, the command failed, and the host regained only a part of the memory.
- If a VM cannot continue on the source after `KILN-E0522`, because another VM uses one of its
  disks, Kiln leaves its other disks unlocked as well. Previously, some of them stayed locked, and
  the VM could not start again on the destination.
- `kiln doctor` reports a host on which KVM cannot create a VM, such as an aarch64 processor without
  a GICv3. It also reports the vulnerabilities whose state in the kernel is `KVM: Vulnerable` or
  `VMX: vulnerable`. It tests `userfaultfd` instead of reading its settings, and names the fixes for
  a container.
- If the reader of its output ends, `kiln device add` still adds all devices, and `kiln fork`,
  `kiln rm --stopped`, `kiln metrics` and `kiln doctor` still report failures. Previously, the exit
  code was 0.
- `kiln ps` and `kiln events` print a newline in a name or a message from the process of a VM as
  `\n`.
- A host receives the last input of a client of the Rust SDK that closes a console or a connection
  to a remote guest, even if the guest still sends output. Previously, this input could be lost.
- `RunningCommand::write_input` of the Rust SDK accepts an input of any size. Previously, an input
  of more than 64 KiB failed.
- The log of a VM from a container image no longer contains `kiln-agent: a connection failed` after
  a client of the guest agent has closed its connection first.
- If nobody reads the output of `kiln snapshot create`, the snapshot of a VM from a container image
  still contains its initramfs. If nobody reads that of `kiln migrate`, the command still reports
  that it could not remove the VM on this host.
- If a guest shuts down or reboots at the moment at which a snapshot or a migration pauses it, the
  request fails with `KILN-E0504`, as at any earlier time. Previously, a shutdown at this moment
  resulted in `KILN-E0301`, and a snapshot after a reboot contained the new, empty guest.
- The time of an aarch64 guest no longer advances by up to 20 s at once if the VM was paused before
  its snapshot, which could cause a soft lockup report. Its time also no longer runs
  backwards after a pause of several days.
- If a snapshot fails because the guest has lost memory, the error now names a fix, like that of a
  restore.
- A reboot of a guest without hotplug memory no longer causes a `memory-resized` event.
- If `kiln fork` fails after it has loaded the missing memory of a restored VM, the VM reports the
  `memory-restored` event. Previously, the event could be lost.
- The `pointer` of an error for an unknown ID in `networks` is a valid JSON Pointer, also if the ID
  contains `/` or `~`.
- The time limit and the cancellation of a request of the Rust SDK to a remote host include the
  lookup of its name. Previously, a name server without an answer could block the request for
  longer.
- A VM whose kernel, firmware or initramfs is a FIFO is refused, and so is one whose console output
  or `lifecycle.panic_dump` is a FIFO without a reader. Previously, `kiln serve` and `kiln run`
  waited for the other end of the FIFO, and did not react to SIGTERM. Console output for a reader
  that comes later needs `serial.output = "fifo"`.
- A request of the Rust SDK with more than 253 open files fails with an error that names the limit.
  Previously, the error of some requests was a lost connection.
- If the connection of a migration stalls, the migration fails after 10 s, and the guest continues
  on the source. Previously, the source could wait for 10 s more while the guest was paused.
- If the trace exporter ends or is too slow, the log of the VM contains a warning after 1, 2, 4, 8
  and so on lost spans. Previously, it contained a warning for each of them.
- If Kiln cannot replace the socket of a killed process because it has no free file descriptor, the
  error says so. Previously, the error was that another process is listening on the socket.
- The time limit and the cancellation of `Client::stream_snapshot` and `Client::stream_dump` of the
  Rust SDK, and the context of `Client.StreamSnapshot` of the Go SDK, also apply if the VM is on
  another host and nobody reads the output. Previously, such a request could block forever.
- `kiln fork` fails before it changes the VM if the runtime directory is full. Previously, a VM with
  an overlay could lose the path of its new overlay, and did not start again.
- The commands and all SDKs report the error from Kiln if Kiln refuses a request before it has read
  all of it, such as `KILN-E0704` for a request of more than 1 MiB, or the reason why it refuses a
  connection to a port of a guest. Previously, the error was often a lost connection or "Broken
  pipe".
- The SDKs for Go and Python encode the IDs of devices and the tags of shares in the path of a
  request. Previously, a request for an ID with a character such as `/` or `?` had another path.
- A fork with a new overlay for a disk that the VM does not have fails in the SDKs for Go, Python
  and TypeScript, as in the Rust SDK. Previously, the overlay was ignored.
- The SDKs for Go, Python and TypeScript refuse a snapshot stream from a remote host whose state
  begins with a line of more than 4 KiB, as Kiln does.
- `Client.CreateDump` of the Go SDK reads only the parts of a crash dump from a remote host that it
  needs.
- `Agent.CopyOut` of the Go SDK closes the destination directory if the agent does not answer.
  Previously, the directory stayed open until the next garbage collection.
- The Python SDK refuses a response with a negative or oversized chunk.
- The Python SDK raises a `NotConnectedError` if the operating system gives up a connection to a
  remote host, and a `ConnectionLostError` if the process of a VM resets a connection to a guest, as
  documented. Previously, it raised a `TimeoutError` and a `ConnectionResetError`.
- `Agent.copy_in` of the Python SDK names the file if a name or the target of a link is not valid
  UTF-8. Previously, the guest agent refused the copy as an invalid message.
- In the TypeScript SDK, `abort(null)` ends a connection attempt to a remote host and a request for
  a port of a guest. Previously, both waited forever.
- `Agent.copyOut` of the TypeScript SDK keeps only one directory of the copy open.
- `Client.migrate` of the TypeScript SDK reports a remote destination that disappears just after it
  has accepted the migration. Previously, this could end the program with an uncaught exception, or
  let the source wait for the destination.
- The TypeScript SDK and `kiln relay` accept the name of a tap device that contains `,queues=`.
- `Client.events` of the Python SDK raises an `InvalidResponseError` for an invalid chunk of the
  response. Previously, the events ended without an error, as if the VM had been deleted.
- The Python SDK raises its own errors for metrics that are not valid UTF-8 and, with Python 3.11,
  for a deeply nested header of a snapshot. Previously, it raised a `UnicodeDecodeError` and a
  `RecursionError`.
- The end of the context ends `CreateNetworks` of the Go SDK, also if a process that the `kiln`
  program has started survives it.
- `Agent.copyIn` of the TypeScript SDK names the file if its name is not valid UTF-8. Previously,
  the error was a missing file.
- The TypeScript SDK stops its relay process if the description of new networks is invalid, and
  raises an `InvalidResponseError`. Previously, the process kept running.
- On macOS, a time limit of more than 24 days no longer causes the error `Invalid argument` in the
  Rust SDK and the commands.
- On macOS, `kiln snapshot create` without `nohup` removes its incomplete snapshot if the terminal
  is closed.
- On macOS, `kiln snapshot receive` notices the end of an incomplete stream from a FIFO. Previously,
  it waited forever.
- On macOS, `kiln exec` and the Rust SDK always notice the end of a connection to the guest.
  Previously, they could wait forever if it ended at the same moment as they began to read.
- On macOS, the Rust SDK closes a TLS connection to the console or a program of a remote VM after
  its user has closed it. Previously, the connection stayed open until the VM sent data.
- The SDKs accept the path of an API socket or of a jail that begins with a hyphen, such as
  `-web.sock`. Previously, `kiln` refused it as an unknown option.
- `kiln migrate` refuses an override with an open file, such as `/dev/fd/5`, at once. Previously,
  the migration failed only after the copy of the guest memory.
- The OpenAPI document describes the header `traceparent`, which every request accepts.
- With a low limit of open files, such as `kiln jail --open-files 1024`, the process of a VM keeps
  [512 descriptors](https://github.com/konradasb/kiln/blob/main/docs/jail.md#restrictions) for the
  API, snapshots and forks. Previously, vsock connections could use all of them.
- A VM starts directly after a kill of its previous process, even if the host has not closed the
  files of that process yet. Kiln waits for up to 500 ms for a tap device, a Unix socket and the
  file of `lifecycle.panic_dump`, as for disks. Previously, it waited only 100 ms for a tap device,
  and not at all for the others.
- With `memory.track_changes`, the guest is no longer slower after its first snapshot has failed or
  was cancelled during the copy of the disks. Previously, Kiln logged its writes until the next
  snapshot.
- A restore from a memory server accepts a snapshot whose working set exceeds the guest memory.
  Previously, the hints to the server could need so much memory that the process ended.
- A signal such as `SIGTERM` also ends a process that receives a migration while the source sends
  data without a pause. Previously, the process reacted only when it had to wait for the source.
- The SDKs start a `kiln` process directly after a kill of the previous process with the same
  socket, and so does `kiln start`. They wait for up to 500 ms until the host has closed the old
  socket. If another process still serves at the socket then, `launch` fails, even if this process
  is too busy to accept connections. Previously, `launch` failed at once, or waited for a busy
  process without a time limit.
- `kiln forward` also ends after the end of the VM if clients connect again and again, such as a
  health check. Previously, it noticed the end only after 2 s without a new client. Many
  simultaneous clients no longer delay its reaction to Ctrl-C.
- Ctrl-C ends `kiln migrate` if the destination accepts the connection but does not answer.
  Previously, the command ignored the signal until the destination answered.
- The progress line of a snapshot, a crash dump or a migration no longer delays the operation. With
  a slow connection to a remote VM, the command could wait for up to 30 s before it began, and
  ignored Ctrl-C during this time.
- `kiln fork` keeps the new overlays of the VM if its process ends during the fork. Previously, the
  command could remove an overlay that contained the latest writes of the guest.
- `kiln rm` removes the directory of a VM even if an earlier command could not finish a file in it,
  for example because the file system of `/run` was full.
- A fork of a VM whose memory server provides less than 2 MiB at once loads all missing memory
  first. Previously, the VM and its children found zeros in place of the pages that had not arrived.
- `kiln snapshot merge` omits a file `working-set` of more than 16 MiB, which no restore can use.
- A restore fails if the file `memory` of the snapshot is truncated while Kiln reads it, and a VM
  stops if a file with its memory was truncated immediately before Kiln mapped it. Previously, the
  guest could read zeros in place of the missing data.
- A VM in a container starts after a kill of its previous process during the creation of the API or
  vsock socket. Previously, it failed with the error `Address already in use` if both processes had
  the same process ID.
- A cancellation of a crash dump takes effect during the search for the version of the guest kernel,
  whichever memory the guest uses. Previously, it could wait for the end of the search.
- `kiln snapshot merge` copies the state of the machine without parsing it. Previously, a very large
  state could need up to 100 times its size in memory.
- A restore and `kiln snapshot merge` read the page map of each incremental snapshot once.
  Previously, the time for these searches grew with the square of the memory size, and the restore
  of a guest with much memory could take seconds longer.
- An interrupted `kiln serve --detach` leaves no process that waits for a VM. Previously, Ctrl-C at
  the start of the process could leave it behind with the name of the VM.
- A restore of an incremental snapshot with `--load eager` and `kiln snapshot merge` search the
  memory files for holes only once. Previously, both could take many seconds if the snapshots were
  on a tmpfs, such as `/dev/shm`, and the guest had changed its memory in many places. For a guest
  with 1 GiB of memory, 400 MiB of data and 2,000 changed places, the restore takes 0.24 s instead
  of 17.6 s, and the merge 0.41 s instead of 17.7 s (Pentium J5040, Linux 6.12, median of 12 runs).
- `kiln snapshot merge` fails if the file `memory` of a snapshot is truncated during the merge.
  Previously, the merged snapshot could contain zeros in place of the missing data.
- A restore refuses a state with more than 256 devices of one kind, with a too large `metadata`, or
  with more than 16 MiB of text in `spec`, before the complete spec is in memory. `kiln snapshot
  inspect` parses only the spec and the first vCPU. Its output now also contains fields with default
  values that the saved spec lacks.
- A restore of a snapshot from a host with another architecture names the required architecture.
  Previously, it reported an invalid state.
- A restore refuses a state whose addresses for large BARs of PCI devices are not behind the guest
  memory.
- `kiln disk convert` syncs the directory of the new image, so that a crash of the host after the
  command cannot remove the image.
- If the destination of a migration cannot parse the description of the VM, the error contains the
  reason, such as an unknown field or an exceeded limit. Previously, it always reported features of
  a later version.
- After a reboot, the guest always starts with only its first vCPU. Previously, another vCPU could
  run code of the previous guest at once, if that guest had started it within about 0.1 ms after the
  start of the VM.
- A VM whose guest waits for a disk server that does not respond stops, reboots and starts again
  without a delay. Previously, the VM lost the writes to its overlays that the guest had not flushed,
  and `kiln start` failed.
- A loss of the memory of a restored guest during its reboot no longer stops the VM, because the next
  guest does not need this memory.
- A restore on a host with another TSC frequency computes the TSC of the guest like KVM. Previously,
  it was up to 2 ms too low per 100 days of host uptime on AMD processors, and it jumped forward for
  a frequency exactly at the lower limit of the tolerance.
- A snapshot or a fork of an x86-64 guest contains its memory type registers (MTRRs), and a reboot
  resets them. Previously, a restored guest found its memory types disabled.
- If `kiln migrate` is interrupted with Ctrl-C after the source has released the VM, the command waits
  for the outcome, normally for some milliseconds. Previously, it reported a cancelled migration and
  left a stopped VM, although the guest ran at the destination. `kiln start` could then start a
  second copy of the guest, and now refuses a VM that has migrated.
- A VM whose migration failed after its client had left can be saved and migrated again.
  Previously, `KILN-E0502` was the result until the next start of the VM.
- The overlay of a VM contains all writes of the guest even if the VM ends because a resume, a reboot
  or a pause for a snapshot has failed on the host. Previously, it lacked the writes since the last
  flush of the guest.
- `kiln migrate`, `kiln rm` and `kiln run` never delete the disk or the initramfs of another VM in the
  image store. Previously, this was possible in these cases:
  - The VM had migrated to a host that shares the store over NFS.
  - The VM was stopped, and belonged to another host or another runtime directory.
  - The VM was a child of a fork, its parent was removed, and a new VM received the name of the
    parent.
- The destination of a migration allocates the memory of a VM with `memory.prefault` during the copy.
  Previously, it always allocated the memory that the guest had not used while the guest was paused,
  regardless of `--max-pause`. This is now necessary only if the copy ends first.
- `kiln snapshot create` adds the initramfs of a `kiln run IMAGE` VM in the foreground. Previously, the
  snapshot lacked this file. A restored VM could then not start again, or did so with the command and
  the environment of a newer VM with the name of the original one.
- `kiln migrate` refuses a VM from a container image if its initramfs is missing on the destination.
  Previously, it deleted the only copy with the VM on the source, and the VM could not start again.
- A guest can no longer send a symbolic link in place of a file that is copied from it. If the copy was
  repeated, `kiln cp` and the SDKs wrote to the target of the link, which the guest had chosen.
- `kiln image` and `kiln run` no longer delete files of the user in the directory that `KILN_IMAGES`
  selects. Previously, they removed files whose names end with `.new` or begin with `partial-`.
- `kiln image remove` of a normal user on NFS keeps the disk of a VM that runs in the foreground on
  another host.
- `kiln image pull` of an image by its digest converts the image again after an update with a new
  version of the disk format.
- A second `Ctrl-C` or `SIGTERM` also ends `kiln run IMAGE` if the program in the guest does not read
  its input. Previously, only `SIGKILL` ended the command, and the files of the VM remained.
- `RunningCommand` of the Rust SDK no longer mixes the messages of several threads.
- A passed-through device without a function reset can no longer write to the memory of the next guest
  after a reboot, before a driver has set it up again.
- A connection that a guest opens over vsock directly after a restore or a fork no longer remains open
  on the host without an end.
- A guest receives the last data of a host program over vsock, even if the program has closed its
  socket while the guest was still sending.
- A reboot or a stop of a VM also completes the removal of a device that is busy for more than 100 ms.
  Previously, the next guest had the device again, and its files stayed locked.
- A migration no longer fails after 10 s if a temporary overlay contains many consecutive GiB of
  zeros. The guest was paused during this time.
- The destination of a migration no longer allocates memory for pages that the guest has filled with
  zeros during the transfer. It could fall behind the source, and then extend the pause beyond
  `--max-pause`.
- `kiln device add` fails before it adds the device if the runtime directory is full. Previously, the
  guest had the device, but the VM lost it at its next start.
- A refused fork or `kiln device add` no longer leaves a hidden file beside a disk with `direct_io`
  and a temporary overlay, if the file system does not support direct I/O.
- A guest with an initramfs gets its address by DHCP on a userspace network with `reach`. Previously,
  the policy dropped the requests, and the guest had no network.
- An entry such as `udp:10.0.0.0/8` in `reach` permits datagrams above the MTU. Previously, only
  their first fragment left the VM.
- `reach = ["internet"]` and domain names no longer permit 168.63.129.16, at which Azure serves the
  configuration of a VM to programs in it.
- The library for memory servers protects the file of a chunk that is also open for writing: another
  user can no longer open it for writing through `/proc`. A VM process could otherwise change a chunk
  of other VMs. The Rust and Go libraries change the mode of the file, as for disk servers.
- A crash dump to a file lists the hotplug memory that the guest had at the pause. Previously, the list
  included changes of the guest directly after the pause.
- `kiln image remove` refuses to delete the disk of a stopped VM on another host, or in another runtime
  directory, that shares the image store. For example, root has another runtime directory in a service
  than after a login. Previously, the VM could not start again.
- A failed or cancelled fork no longer deletes an overlay with data of the parent. This happened if
  another client forked the same VM at the same time. It concerns `kiln fork` and all SDKs.
- A vhost-user network card whose driver uses only the control queue connects again after a restart of
  its back end. Previously, it hung, also at a reset of the device, a snapshot and a migration.
- The migration of a VM with much unused memory no longer fails. The source sent nothing while it
  read memory that contains only zeros, and the destination gave up after 10 s.
- A VM that is killed, or whose deadline passes, during the handover of its migration waits for the
  reply of the destination, for at most 12 s. `kiln migrate` then ends with the outcome of the
  migration, and `kiln start` refuses the VM if its guest runs on the destination. Previously,
  `kiln migrate` never ended, and `kiln start` could run a second copy of the guest.
- `kiln start` keeps the changes that `kiln update`, `kiln resize` and `kiln balloon` made to a
  background VM, such as a shorter `reach`, another number of vCPUs or a removed deadline.
  Previously, a stopped VM started again with its original settings, so a guest could regain a
  network that it had lost. So could a clone. The memory size at the start remains the original one.
- After a failed sync of an overlay, a snapshot with a copy of the disk fails. Previously, it
  succeeded, although the copy could lack writes of the guest.
- After the host has failed to write a raw disk or a pmem image, no later snapshot or migration of the
  VM succeeds, and a flush of a guest reports the failure also for a device that was added to the
  running VM. Previously, a second attempt could succeed although data was lost.
- A child of a VM that `kiln run IMAGE` runs in the foreground can be stopped and started again.
  Previously, `kiln start` failed, because the initramfs had been deleted.
- A background VM that arrives with the name of its source, on a host with the same image store, still
  exists after a restart of the host. Previously, it had no record, and `kiln rm` on the first host
  could delete its files.
- `Client.Migrate` of the Go SDK and `Client.migrate` of the Python SDK return the outcome of a
  migration that is cancelled after the release of the VM. Previously, they reported a cancellation,
  although the VM ran at the destination.
- `kiln run` with `lifecycle.on_stop` = `stay` reports the error of a crashed or failed VM, and its
  exit code, also after `kiln rm`. Previously, it reported that the VM was killed, and exited with 0.
- On a Mac, a write of a guest to a disk with several queues no longer hangs if the guest writes
  during a snapshot.
- A migration syncs the disks that both hosts share while the guest runs, and not only during the
  pause. Previously, the pause could last seconds longer than `--max-pause` if the host had not
  written much of the guest's data yet, and the migration failed after 10 s. The migration of a
  paused VM no longer fails for the same reason.
- `kiln pause` fails with `KILN-E0502` while a migration hands the VM over to the destination.
  Previously, it succeeded, but the guest continued at the destination.
- The file of merged layers exists after a crash of the host as soon as `kiln disk merge` has ended.
  Previously, the directory could lack the new file, although the original layers were removed.
- `kiln fork` fails before it changes the VM if the disk with the image store is full. Previously,
  the record of the VM on this disk could keep its old overlays.
- A snapshot or a fork directly after `kiln reclaim` no longer keeps the free memory of the guest
  occupied until the next reclaim.
- A snapshot or a fork of a guest that runs nested guests contains the correct address of a pending
  page fault, and the correct cause of a pending debug exception.
- A reboot discards the addresses that the previous guest had looked up for rules with domain names.
- If a disk or a vhost-user back end does not respond at the end of a VM, the overlays of the other
  disks still receive the writes that the guest has not flushed. The same applies to a failed reboot.
- A VM does not reboot while a vhost-user back end that violated the protocol or did not reply in time
  keeps its connection open, because it could write to the memory of the next guest. The VM stops
  with an error after 5 s.
- `kiln ps` and `kiln inspect` no longer show the exit code of an earlier boot for a guest that powers
  off before it starts its vsock driver.
- If `kiln update` fails after a part of the changes, the VM keeps this part also after a restart.
  Previously, `kiln start` undid it, so a guest could regain a network that it had lost.
- `kiln start` refuses a VM that `kiln migrate` has moved to another host also if its process has
  ended before the removal of its files. Previously, the guest could run twice.
- `kiln events` and `kiln logs --follow` continue if the VM was stopped and then started again over the
  API. Previously, they ended at the earlier stop.
- `kiln exec` and `kiln run IMAGE` fail with exit code 125 if their standard input cannot be read, for
  example after an I/O error. Previously, the program in the guest took the data so far for complete.
- An ELF kernel for x86-64 with zero-initialised thread-local variables (`.tbss`) is loaded completely.
  Previously, the data after these variables was missing in the memory of the guest.
- If `Client.Fork` of the Go SDK is cancelled, it ends all children of a parent that is still busy.
  Previously, only the first child received the request, and the others could remain without a socket.
- A remote console, or a remote connection to a program in the guest, of the Python SDK delivers all
  input from before its close, also if output still arrives. Previously, the last input could be lost.
- The `timeout` of a remote client in the Python SDK includes the lookup of the host name.
- A remote console, or a remote connection to a program in the guest, of the Go SDK delivers all input
  from before `Close`, also if output still arrives. Previously, the last input could be lost.
- A network card that `kiln device add` adds keeps its generated MAC address when the VM is stopped and
  started again. Previously, it received a new one.
- `kiln device add` waits until the VM has added the device, also if the guest is still loading its
  memory. Previously, the command failed after 30 s, but the VM could add the device later, and lost it
  at its next start.
- Several `kiln device add` commands at the same time choose different IDs for their devices.
- Ctrl-C during `kiln run --detach`, `kiln create` or `kiln snapshot restore` either removes the new
  VM or prints its name first. Previously, a VM could remain whose name the user did not know. A VM
  that cannot start is removed too.
- A snapshot of a VM from a container image is durable with its initramfs when `kiln snapshot
  create` or `kiln snapshot merge` ends. Previously, a power failure of the host could empty this
  file, and a restored VM could then not start again after a stop.
- A sparse file in a layer always gets its own name. Previously, it could get the placeholder name
  that GNU tar stores for programs without support for sparse files.
- `kiln dump` with the URL of a remote VM works, and so do the same functions of the Rust SDK.
  Previously, they always failed.
- Go SDK: an override with an empty `HostPorts`, `Layers` or `ReferencedFiles` removes the saved
  values. Previously, the SDK did not send it, so a restored guest kept its access to all saved
  sockets of the host.
- `kiln start` starts a stopped VM of `kiln run` with `lifecycle.on_stop=stay` again in its terminal.
  Previously, the command removed the VM, and failed. After a start through the API, Ctrl-C ended
  Kiln instead of going to the guest.
- TypeScript SDK: a cancellation of `migrate` that is too late returns the outcome of the migration.
  Previously, the SDK reported a cancellation although the VM had moved. SIGTERM now cancels the
  request of a `kiln relay` command, which still prints the response.
- Shared directories: a file that the guest has open remains usable after a restore if the guest
  renames it, or uses another spelling of its name on a file system that ignores case.
- Shared directories: the VM process no longer receives the descriptor of a directory that a hostile
  guest opens as a file.
- `kiln image import` accepts a name with a digest, such as `alpine@sha256:...`, only for the image
  with this digest. A complete digest never selects an image by its name.
- Go, Python and TypeScript SDK on macOS: a signal for a command in the guest, such as `SIGUSR1` or
  `SIGCONT`, has its number in Linux. Previously, `SIGCONT` stopped the command. On all hosts, the
  SDKs refuse 0 and real-time signals, which ended the command.
- Python SDK: `launch` raises a `LaunchError` if the program does not exist, instead of a
  `FileNotFoundError`. A connection to a port of the guest and a copy from it report the reason of
  the agent if it refuses them early, instead of a `BrokenPipeError`.
- Go, Python and TypeScript SDK: the start of a process in a jail fails at once if the path of its
  socket on the host exceeds the limit of the system. Previously, the SDKs killed the process after
  10 s.
- `kiln run` and `kiln image import` refuse an OCI layout with several images that fit the host, unless
  `--select` names one. After a second `skopeo copy` to the same tag, they used the replaced image
  without a notice. `--select` also accepts a digest.
- A program starts in a working directory that its user cannot enter, as with Docker. Many images
  combine `/root` with another user. Previously, the program did not start.
- Files in image layers have their complete paths if the tar header has an unusual version.
- Images whose upper layers replace everything in the first 128 MiB of the disk work, such as after
  `RUN chown -R` in an image built from scratch. Previously, the guest could not create directories
  on such a disk, and marked its filesystem as damaged. After the update, run `kiln image pull` or
  `kiln image import` again for such an image, and create its VMs again.
- The error for a missing layer names it, instead of claiming that the registry has no such image. A
  download also survives a refused connection after the manifest.
- `kiln cp` and the copies of the SDKs report content that a network filesystem such as NFS could not
  store, also if the filesystem reports the error only when the file is closed.
- The paths of copies follow the same rules in all SDKs. A final `/` is permitted also for a new
  directory. A copy from a guest that sends no file is an error.
- A program in the guest that kept a file of a shared directory open during an exit of the file server
  can no longer write to another file after a snapshot and a restore. Its writes fail.
- The errors of `kiln resume`, `kiln update`, `kiln debug` and of a disk that is added contain the
  same fix as those of other commands with the same cause.
- The console of a VM passes on the input of all clients in turn. One client with endless input no
  longer blocks the clients that attached after it.
- A client attaches to the console at once, also while `serial.rate_limit` delays the output.
- SDKs: If the server or a gateway closes an event stream, `events` connects again and continues after
  the last event. Previously, the events ended as if the VM had been deleted, or with an error. The
  SDKs also repeat the request for a short time if a VM already has 40 event streams. See [decision
  0287](https://github.com/konradasb/kiln/blob/main/docs/decisions/0287-resumption-of-event-streams.md).
- Python and TypeScript SDKs: The memory for a response no longer depends on the number of pieces in
  which it arrives. In the TypeScript SDK, the same applies to the output of `Agent.run`.
- In the Python SDK, the `timeout` of the client also applies to `events` and `wait`, until the
  server responds.
- In the SDKs for Go, Python and TypeScript, a disk with `direct_io` no longer leaves an empty
  overlay file if the file system refuses direct I/O.
- `kiln update` applies several `--net` flags for one network card together. The last one replaced
  the others without a message, so that `--net reach=dns --net send_rate_limit.bandwidth=50MiB` did
  not restrict the egress.
- `kiln update --net id=1,…` fails, because the ID is not a text. It changed the card `net0`. The
  correct form is `id="1"`.
- `kiln disk merge --vm` leaves no file after a request that was never sent, and changes nothing if
  the record of the VM cannot be written.
- A fork that failed because the process of the VM ended leaves no empty overlay.
- The limit of open references of a shared directory also applies to files that the guest has removed.
- A snapshot or migration soon after a fork waits until the frozen overlay of the parent is on the
  storage, and fails if the host cannot write it. Before, a loss of power or a storage error could
  leave a snapshot whose disk was older than its memory. The guest runs during this wait of a snapshot.
- `kiln cp` and the copies of the SDKs from a guest contain only files of the copied directory, also if
  a program in the guest replaces a directory by a link during the copy.
- A reset or reboot of a guest no longer fails while a new vhost-user back end listens, but does not
  answer yet. The VM could end with an error.
- A pause or snapshot no longer fails after 5 s if a vhost-user back end exits at the same moment and
  its successor is available.
- A vhost-user back end that breaks the protocol again and again, but never closes its connections,
  can no longer use up the file descriptors of the VM process.
- `kiln exec --user` and the SDKs accept a user ID and a group, such as `1000:1000`, like `kiln run`.
  This needs an agent of this release in the guest.
- Kiln no longer deletes the record of a VM or an image when a storage error, such as that of a lost
  network share, prevents the check whether the record is still needed.
- An incremental snapshot contains all writes to a disk, also if a snapshot without this disk failed or
  was cancelled before. It could lack the writes since the failed snapshot, without an error, so that a
  restored guest had old data on this disk.
- A guest that causes traps while the debugger does not read can no longer increase the memory use of
  the VM process without limit.
- The debugger no longer reports a hit of a removed watchpoint for a later one at the same address.
- The file of a merge that the host did not complete, for example after a loss of power, is refused as
  an overlay. It looked like an empty overlay.
- A `kiln run` or `kiln create` of an image that fails no longer deletes the files of a VM that another
  command creates with the same name at that moment.
- A VM restored with `--load eager` from an incremental snapshot can move to another host if its guest
  gave back hotplug memory between the snapshots. Before, every migration of this VM failed.
- TypeScript SDK: The cleanup after a failed `fork()` no longer uses the `timeoutMs` of the client. With
  a short limit, a child could remain, and a busy parent could lose the file of its new overlay.
- Go, Python and TypeScript SDKs: Recording a working set always writes to a new file.
- An error message of `kiln run IMAGE` with the end of the console log no longer reads the whole log
  into memory.
- `kiln metrics` and `kiln ps` ask all VMs at the same time. Before, each VM without a response delayed
  `kiln metrics` by 30 s.
- `kiln run -e NAME` fails if the value of this variable on the host is not UTF-8. Before, the guest
  received no variable, without a message.
- Layers of images in the original tar format can contain directories with paths of more than 100 bytes.
- Rust SDK: The client accepts interim responses, such as `100 Continue`, of a proxy before the response
  of Kiln.
- A stop of a VM reports an error if the host could not write the last data of the guest to an overlay,
  for example because the storage was full. Before, only the log contained a warning. The error is in
  `kiln inspect` and in the event `stopped`. Data that the guest had flushed was not affected.
- TypeScript SDK: Of two concurrent forks with the same socket for a child, the one that fails no longer
  deletes the child of the other.
- Python SDK: `Command.close()` and the end of its `with` block no longer hang while a write to `stdout`
  or `stderr` is blocked, or if such a write calls `close()`.
- All SDKs and `kiln migrate`: If the source does not respond to the cancellation of a migration, the
  code of the error is `KILN-E0522`, because the guest may run at the destination. Before, the error
  only reported the cancellation.
- Go, Python and TypeScript SDKs: The PCI address of a device of the host can have uppercase digits or a
  domain with leading zeros, such as `00000000:01:00.0`, as in the API. Before, the SDKs did not find the
  device.
- Python SDK: An exception from a signal handler during `create_networks()`, such as Ctrl-C, removes the
  new networks. Before, they could exist until the end of the program.
- Python and TypeScript SDKs: A call that adds a disk removes its new overlay if the request was not
  sent, for example because the time limit ended before.
- Go SDK: The disk server and the memory server log the last message of a VM that then closes its
  connection. Before, the reason why Kiln had stopped using the server could be missing in the log.
- Go SDK: The disk server prefetches the whole disk if `ReadAhead` is larger than the disk. Very large
  values disabled it.
- `kiln exec`, `kiln cp`, `kiln forward`, `kiln attach` and `kiln snapshot create` use the paths that Kiln
  recorded for a background VM.
- `kiln fork` keeps a child whose process does not respond and does not end, and the error names it.
  `kiln ps` lists the child, and `kiln rm` removes it. Before, its process could continue to run without
  a record.
- Ctrl-C in GDB and `kiln pause` stop a guest that reaches one of its own breakpoint instructions at the
  same moment. Before, the guest continued.
- An error message from a guest is always printed as one line.
- `kiln exec --terminal=always` and the SDKs end a command with a terminal when its input ends without
  a line feed. Before, a command such as `cat` waited forever. This requires the new guest agent.
- The guest agent refuses the user and group ID 4294967295, which Linux does not support.
- `kiln exec --directory` with a relative path runs a program with a relative path, too. Both are
  relative to the root directory of the guest.
- The guest agent supports 256 commands at once, as documented. Before, it had too many open files at
  about 170 commands.
- A VM can have several PCI devices of one IOMMU group also on hosts without `/dev/iommu`, for example
  a graphics card and its audio function. Before, the second device was refused.
- A PCI device of the host with a pin interrupt continues to work in a crash kernel of the guest. Before,
  its interrupt could stay masked if the guest crashed while it handled the interrupt.
- A BAR of a PCI device whose addresses belonged to another BAR gets them as soon as the other one has
  moved, also without a further access of the guest.
- The events of a VM are complete if its guest stops or reboots during `kiln reclaim`. Before,
  `kiln events` never reported this change.
- `kiln stop` with several VMs treats each of them independently. Before, a VM that did not respond
  delayed the repeated shutdown requests to the others, and their guests could be killed after a
  single request.
- `kiln stop` uses the time limit with which the VM was created, and reports a VM as killed only after
  the kill.
- Text from a snapshot or from the process of a VM can no longer contain control characters for the
  terminal in the errors of all commands, in the output of `kiln snapshot create` and in that of
  `kiln logs --kiln`.
- `kiln jail --root .` works. Before, it failed with `KILN-E0802`, unless the working directory was a
  mount point.
- A VM that loads its memory from a server no longer ends if the guest releases a vCPU that waits for
  the server for more than 5 s.
- A command with another runtime directory, such as `sudo kiln rm web` outside a login session, no
  longer removes or replaces the initramfs of a running VM in the foreground with the same name.
- The process of a background VM logs why the VM has crashed or failed, so `kiln logs --kiln` shows
  the error. Before, only `kiln inspect` and the events contained it.
- The console log of a VM continues after its file system was full. Before, one failed write ended
  the log until the end of the VM. The same applies to a pipe that another process has set to
  non-blocking mode.
- A full file system during a fork only delays the flushes of the VM and its children until there is
  space. Before, all their flushes failed until the VMs were started again.
- The CLI and the SDKs for Rust and Python connect to a remote host if only its first address does not
  answer, for example because a network drops IPv6 packets. Before, this address used the whole time
  limit.
- `kiln events` continues if the process of the VM closes its connections because it has too many open
  files. Before, the command ended successfully although the VM was running.
- A trace file has no damaged line after a batch for which the file system had too little space.
  Before, the next batch continued the incomplete line.
- A running VM stays reachable over TLS if the host lacks resources, such as open files, at the moment
  when Kiln checks whether the process of the VM still runs. Before, this ended the remote access.
- A restored VM whose memory cannot be loaded, for example because its memory server has ended, stops
  at once also if this happens while it resumes. Before, it stopped after 10 s, and the guest could
  read zeros shortly before that.
- A guest keeps its disks and its network if the host lacks a resource, such as open files or memory,
  while the VM resumes after a pause, a snapshot or a fork. The device waits and continues when the
  resource is back. Before, the guest could not use it until a reboot.
- A disk on storage that does not respond, such as NFS or FUSE, no longer delays new disks and forks
  of other VMs of the same family. Before, the process that prepares their disks could wait for this
  storage.
- A request with open files, such as a fork, gets the error
  [KILN-E0104](https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e0104) if the process
  of the VM has too many open files to receive them. Before, the process closed the connection
  without a reason.
- A lack of open files or memory on the host always has the error code
  [KILN-E0104](https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e0104). Before, the
  code depended on the operation, and could mean an error in Kiln or a missing disk server.
- If two programs launch a VM process with the same socket at the same time, one launch of the SDKs
  now fails. Previously, both returned the same process. The SDKs recognise their process by the new
  option `--launch-id` of `kiln serve` and `kiln jail`, and by the new field `launch_id` in the
  response to `GET /v1/version`. They therefore require a `kiln` program of their own version or a
  later one, as [documented](https://github.com/konradasb/kiln/blob/main/docs/versions-and-support.md),
  and the error names this requirement.
- After a fork without a response, the SDKs no longer delete a VM that another program has started
  at the socket of a child in the meantime, and keep its socket.
- After an aborted `fork`, the TypeScript SDK no longer deletes the child of a concurrent fork. An
  aborted `addDisk` no longer leaves an empty overlay, and an aborted `migrate` reports an unknown
  outcome only if the request may have been sent. The SDK uses the new option `--report-ready` of
  `kiln relay`.
- If two programs record the working set of the same snapshot at the same time, the earlier recording
  fails. Previously, it could add an incomplete working set to the snapshot.
- Clients of the API that send nothing, read nothing or follow the events no longer prevent other
  clients, such as `kiln stop`, from reaching the VM. While there are more than 40 connections, the
  process closes those whose client has kept it waiting for 2 s, and it serves at most 40 event
  streams. Clients that repeat requests without a pause no longer delay the handling of events of the
  VM. See [requests](https://github.com/konradasb/kiln/blob/main/docs/api.md#requests).
- A client of the API that sends a request with a body of more than 1 MiB can read the error. Before,
  the process closed the connection while the client was still sending.
- Many long streams through `kiln expose`, such as consoles, commands and connections of `kiln
  forward`, no longer prevent a short request, such as that of `kiln stop`. The gateway now connects
  320 clients instead of 48 to the VM, and reserves 64 of these places for clients that have been
  connected for less than 10 s. A client that accepts no data for 10 s no longer keeps its place
  either. See [limits of remote
  access](https://github.com/konradasb/kiln/blob/main/docs/remote-access.md#limits).
- `kiln expose` continues to serve its connected clients if the process of the VM is suspended and
  cannot accept another connection. Before, all of its clients waited.
- Programs on the host that connect to the vsock socket of a VM and send no request no longer block
  further connections. At the limit of 1024 connections, a new one replaces the oldest of them.
- A snapshot or crash dump to a stream fails if the reader accepts no data for 5 minutes, and the VM
  resumes. Before, a suspended or stopped reader kept the VM paused without a limit. See
  [streams](https://github.com/konradasb/kiln/blob/main/docs/snapshots.md#streams).
- `kiln image pull` and `kiln run IMAGE` download with fewer threads if the host permits no more.
  Before, the command ended with a panic. `kiln debug` and `kiln relay` report this lack as
  [KILN-E0104](https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e0104).
- If the process at the destination of a migration ends just before the source releases the VM, or
  waits in vain for the release, the guest continues on the source. Previously, the source kept the
  VM paused and reported `KILN-E0522`, although the guest certainly did not run at the destination.
- If the process of a VM ends during its migration, `kiln migrate` reports
  [KILN-E0522](https://github.com/konradasb/kiln/blob/main/docs/errors.md#kiln-e0522) and names the
  next steps, because the guest may run at the destination. Previously, it reported only a lost
  connection.
- If the destination of a migration refuses the VM after its release, and another VM uses one of the
  disks by then, the error says that the VM stays paused on the source. Previously, only the log of
  the VM contained this.
- A destination that refuses a VM during the handover removes its records of the VM first. Before, it
  listed a stopped copy of the VM if it was killed at this moment. The error also names a copied
  overlay that the destination could not remove.
- In a shared image store, a VM that arrives no longer replaces the record of another VM that has
  arrived under the same name and whose source still exists. The other VM was missing after a restart
  of its host.
- A killed `kiln create`, `run --detach`, `snapshot restore` or `fork` leaves no running VM that
  `kiln ps` does not list. See
  [decision 0279](https://github.com/konradasb/kiln/blob/main/docs/decisions/0279-records-of-interrupted-commands.md).
- After a kill of `kiln fork`, `kiln start` uses the overlay with the newest data. Previously, it
  refused the VM, because its record named the overlay from before the fork.
- After a kill of `kiln migrate`, `kiln start` starts no second copy of a guest that may run on the
  destination.
- After a kill of `kiln device add`, the next start of the VM has the device with its overlay if the
  guest has used it.
- SDKs: `kill` of a launched process also ends the VM if the command has a wrapper such as `sudo`. In
  the Rust SDK, this is the new method `Client::kill`. See
  [decision 0280](https://github.com/konradasb/kiln/blob/main/docs/decisions/0280-kills-and-overlays-of-concurrent-sdk-calls.md).
- SDKs: if a VM refuses a disk with a new overlay, a concurrent call that adds a disk with the same
  overlay keeps the file. Previously, its data was lost with the end of the VM.
- Errors in a spec file name the file, and a syntax error in TOML is one readable line, such as
  `vm.toml: invalid syntax: key with no value, expected '=' at line 2 column 6`. If a field such as
  `name` follows a table header, the error says that it belongs before the first one.
- Errors of a kernel, firmware or initramfs name the file, also if the file is a directory or has an
  unsupported format. Previously, an initramfs that was a directory stopped the VM after its start.
- Errors of arguments say what the command expects. An unknown error code refers to the list, an
  unknown log level lists the levels, and `kiln expose --listen localhost:7443` asks for an IP
  address. `kiln update` and `kiln device add` without a change list all options, and not only
  `--net` or `--disk`.
- Errors of commands for a stopped VM name the VM and the command that starts it again. `kiln exec`,
  `kiln cp` and `kiln forward` say how to proceed if the guest has no agent, and an address without
  `https://` in place of a name leads to the URL of a remote VM.
- The advice for the size of an image uses `truncate -s`, which also works on a Mac.
- Errors of a file that contains neither a snapshot nor a container image name the file, and those
  of a missing snapshot say what to specify. If `kiln run web.toml` finds no such image, it refers
  to `--file`. `kiln run` checks the name of the VM before it downloads the image.
- `kiln forward` and the SDKs connect to a busy server in the guest for up to 40 s, if `--wait` or
  the time limit permits this. Previously, the guest agent gave up after 10 s, so some of many
  simultaneous connections failed. This requires the new version of the agent in the guest.
- `kiln image pull`, `kiln image import` and `kiln run` succeed if `kiln image remove` removes the
  same image at the same time. Previously, they could fail with `KILN-E1101`.
- `kiln image remove` removes images from a full disk. Previously, it first had to write a small
  file, and failed.
- `kiln image list` warns of damaged images, and `kiln image remove` removes them. Previously, the
  commands ignored these images, which still occupied their storage.
- `kiln image remove` removes 100 of 5,000 images in 5.4 s instead of 41 s (one run each, Apple
  M4).
- If the file with the names of the images is damaged, the error says how to restore the names, and
  `kiln image pull` fails before the download. If the disk is full, all errors of the image store
  say how to continue.
- `kiln image pull` and `kiln run` accept images with more than 120 layers under the default limit
  of 256 open files on a Mac, and with up to 500 layers under that of 1,024 on Linux.
- If the disk is full, a failed `kiln image import` also removes the layers of interrupted
  downloads, which no command lists. They can occupy up to 8 GiB.
- `kiln image remove` no longer removes an image while `kiln run` or `kiln create` creates a VM from
  it. If the image was removed just before, these commands download it again.
- The commands for [certificates of remote
  access](https://github.com/konradasb/kiln/blob/main/docs/remote-access.md#certificates) create
  certificates with the extensions that RFC 5280 requires. `ssl.create_default_context` in Python
  3.13 and later refused the previous ones. The Python SDK accepts both. The commands now also work
  with the `openssl` of macOS.
