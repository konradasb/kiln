# Threat model

This page describes who can attack what through Kiln, what stops them, and what does not. Read it
before you run untrusted code, especially [what you have to do](#what-you-have-to-do).

It covers the development version, on x86-64 and aarch64. What applies to only one of them is
marked.

## Summary

| Actor | Trusted with | Not trusted with |
|---|---|---|
| The guest: its kernel, programs and drivers | itself | everything else |
| API clients of a VM | everything that the user of the VM process can do | other users of the host |
| Snapshots, overlays and disks from third parties | being the guest that they claim to be | the host |
| A container image and its registry | being the guest that they claim to be | the host, and the credentials for other registries |
| A memory server | the content of its guest's memory | the host, and Kiln's process |
| Network clients, through `kiln expose` | the VM's entire API, once they present a certificate | anything before that |
| The host: its kernel, its processor, root | everything | |

One rule follows from the first row and determines most of what follows: **a VM belongs to one
tenant.** So does a [family of forks](#a-family-of-forks-is-one-tenant).

## Protected assets

1. The host: its files, memory, network and other processes.
2. Other VMs: their computations and their availability.
3. The VM itself, against anyone who is not its user.

A VM is not protected from the host. Root on the host can read and modify guest memory. Processor
features that prevent this, such as SEV-SNP or TDX, are not supported.

## Attacks by a guest

The guest is hostile. It can run arbitrary code in its kernel, and it knows Kiln's source.

### Attack surface

| Component | Location | Controlled by the guest |
|---|---|---|
| KVM and the processor | the host kernel | instructions, registers, interrupts |
| KVM's nested virtualization, only on x86-64 with `cpu.nested_virtualization` | the host kernel | control structures and page tables of nested guests |
| KVM's Hyper-V interface, only on x86-64 with `cpu.hyper_v` | the host kernel | registers and hypercalls that Kiln declares to the guest |
| Device and PCI registers | one Kiln thread per vCPU | the address, size and value of each access |
| Device queues | one worker thread | the entire queue and its descriptors, even while they are being read |
| Disk requests | the host kernel, through `io_uring`, or `preadv` and `pwritev` for small writes, for images on a tmpfs and on hosts without `io_uring` | position, length and data |
| Network card packets | the host kernel, through a tap device, or passt, or gvproxy on macOS | all bytes |
| Queues of a network card, only with `vhost = true` | the host kernel (vhost-net) | the entire queue and its descriptors |
| Queues of a [vhost-user device](vhost-user.md) | the back end, a process that you provide | the entire queue and its descriptors |
| [PCI devices of the host](pci-passthrough.md) | the device and its firmware, the IOMMU and `vfio-pci` in the host kernel, and the vCPU thread | the registers of the device, its configuration space and its interrupts |
| vsock connections | the worker, and programs on the host | the host port, and all data |
| Shared directories, also [added ones](decisions/0237-hotplug-of-shared-directories.md) | one confined file server process per directory | all requests, and all names and contents in a writable directory |
| The console | the worker, and whoever reads it | all bytes |
| `kiln exec`, `kiln attach`, `kiln cp` and `kiln forward` | the command's process, with its user's rights | everything that appears to come from the agent |

### Defences

Each layer assumes that the previous one has failed.

1. **Kiln is written so that a guest cannot confuse it.** Nearly all of it is safe Rust. `unsafe`
   code is confined to a few small modules, with a justification at each use. Guest input is copied
   once and validated before use, and arithmetic on it is checked. Everything that a guest can reach
   is [fuzzed](decisions/0025-fuzzing.md), as is every external file and message.
   [Proofs](decisions/0223-proofs-with-kani.md) cover the bounds checks of guest memory, virtqueues,
   PCI registers and disk sectors.
2. **The attack surface is small.** The machine has virtio devices, a serial port, a clock, a power
   button and, on x86-64, only as much of a keyboard controller as a restart requires. There is no
   VGA and no USB. A VM with [firmware](firmware.md) also has the PCI configuration ports and a
   timer.
3. **A compromised thread can do little.** Each kind of thread has a [system call
   filter](decisions/0020-system-calls-of-each-thread.md), plus
   [Landlock](decisions/0037-what-threads-may-do-with-paths.md) restrictions on hosts that support
   them. A thread that a guest can reach cannot open a file, start a program, use IP sockets or make
   memory executable. A system call that the filter does not allow kills the process. No switch
   disables these restrictions. They do not replace the jail, see [VMs without a
   jail](#vms-without-a-jail).
4. **The process has few privileges,** if you [run it in a jail](#what-you-have-to-do). It then runs
   as its own user without any capabilities, with a root directory that contains only what you put
   there, in an empty network, with resource limits.
5. **The process has no secrets of its caller.** With or without a jail, it keeps only the
   environment variables that it needs, and overwrites all others before the guest starts
   ([0277](decisions/0277-environment-of-vm-processes.md)).

### Residual risks

- **A bug in KVM or the processor.** A guest that escapes KVM is in the host kernel, and nothing
  described here stops it. Keep the host kernel and the processor microcode up to date. Leave
  [nested virtualization](nested-virtualization.md) off, which is the default: it adds a large part
  of KVM to the attack surface.
- **Side channels.** VMs that share a core, a cache or memory can learn about each other. See
  [Side channels](#side-channels).
- **Access that the thread needs for its work.** An attacker who takes over the worker can read and
  write that VM's own disks, packets and memory, use its shared directories, and connect to its
  vsock sockets. All of these belong to the guest anyway.
- **Locks on shared images.** A VM process locks its images, and can still change these locks while
  the guest runs. An attacker who has taken over the process can lock a read-only image exclusively
  if no other VM uses it at that moment. No other VM can then start from the image until the process
  ends. The content of the image does not change.
- **Load.** A guest can use all the CPU time, memory and bandwidth that you give it. Limit them with
  a control group, and limit its disk and network traffic with `rate_limits`.

### VMs without a jail

The threads of a VM process share its memory. An attacker who has taken over one of them can
therefore use the permissions of all of them. If the process does not run in a jail, the attacker
can also reach:

- **Unix sockets of the host**, if the VM has `vsock.host_ports`, a vhost-user device, a disk server
  or a memory server that can be restarted, or if it is forkable and has a vsock device. The process
  can connect to every socket at a path that its user can access, such as that of a session bus, of
  a container engine or of the API of another VM. The program behind the socket can then start
  programs or open files for the attacker. A disk server of a disk that was added to a running VM
  does not give this access: the process can then connect only to sockets of type `SOCK_SEQPACKET`
  in the directory of the server ([0228](decisions/0228-hotplug-of-served-disks.md)).
- **All Unix sockets in the directory of a vhost-user back end** whose device was added to a running
  VM ([0249](decisions/0249-hotplug-of-vhost-user-devices.md)). Create the socket of each back end
  in a directory of its own.
- **The directories of the VM's own sockets.** The process can remove files from them and from their
  subdirectories, but cannot open them. Use a separate directory for the sockets of each VM. On a
  host without Landlock, the process can remove all files that its user can remove. `kiln doctor`
  reports whether the host has Landlock, and the log of each VM contains a warning if not.

A process of root keeps at most the capabilities `CAP_IPC_LOCK` and `CAP_DAC_OVERRIDE`. With the
second one, the permissions of files and sockets do not apply to it.

If Kiln itself crashes, the host can write a core dump of the VM process, as its limit for core dumps
allows. The dump explains the crash ([0087](decisions/0087-crashes-of-kiln.md)). It does not contain
the guest memory, but it does contain the vCPU registers and data that a device was transferring. To
prevent core dumps, start Kiln with the limit zero: `ulimit -c 0`, or `LimitCORE=0` in a systemd
unit. A jail always has this limit.

A [jail](jail.md) with a separate user for each VM limits both. The process can then reach only the
sockets and files in its root directory, and its own network namespace. Kiln's commands and the
SDKs for Rust, Go and Python check the user of the process behind an API socket, and do not follow
the symbolic links of other users. The SDK for TypeScript checks only the links
([0275](decisions/0275-commands-for-vms-at-an-api-socket.md)).

### VMs on macOS

A Mac has no jail, no filter for system calls and no Landlock. A [sandbox
profile](../crates/kiln-confinement/README.md#macos) confines the VM process instead, before the
guest runs. An attacker who has taken over the process cannot open files, start programs, use the
network, signal other processes or list them. The process can connect only to the Unix sockets in
`vsock.host_ports`, and can remove only the VM's own files. A child of a fork inherits the profile
of its parent, so it can also remove the sockets of its parent.

The process of a VM with `lifecycle.forkable = true` can also create processes, which inherit the
profile. A second process with the same profile, the helper, [creates the
children](decisions/0267-snapshots-on-macos.md#forks). The helper has the memory of the guest only
during a fork.

The network card of a guest leads to [gvproxy](macos.md#networks), a separate process with the
user's rights. A second sandbox profile permits it to use the network and the name service, and
denies access to other files, programs and Unix sockets. An attacker who has taken over gvproxy can
therefore connect to services on 127.0.0.1, which the guest itself cannot. gvproxy has an interface
that publishes ports, which the guest can reach. A random token, which Kiln does not keep, protects
it ([0264](decisions/0264-userspace-networking-on-macos.md)).

The server of a [shared directory](macos.md#shared-directories) is a separate process, as on Linux.
Its sandbox profile permits access only to the files below the path of the directory, and neither
networks nor other programs. The profile lets the server create processes, which inherit it, because
each child of a forked VM needs a server of its own. The server of a VM that is not forkable refuses
to do so. In a VM with `lifecycle.hotplug`, the process
that starts the servers of added directories has no profile, because its servers could not install
theirs. This process has no contact with the guest. It accepts only an open directory and a socket
from the VM process ([0265](decisions/0265-shared-directories-on-macos.md)).

The processes that download and convert a [container image](#container-images) have sandbox profiles
too. The one that decompresses the layers can use only files that are open already. The one that
downloads can also open TCP connections and resolve names. The command checks their memory every
100 ms, and ends a process that uses more than 2 GiB
([0266](decisions/0266-container-images-on-macos.md)).

The process that exports [traces](tracing.md) can connect only to the port or the Unix socket of the
collector.

Three other risks are higher than on Linux:

- **The kernel of the host.** The attacker can use most system calls, and a call that the profile
  denies does not end the process.
- **Load.** macOS has no control groups. Only the spec limits a VM, with the number of its vCPUs,
  the size of its memory and its `rate_limits`.
- **Snapshots from others.** The state of the interrupt controller has a private format of Apple.
  Kiln limits its size, but only Hypervisor.framework validates it, before the sandbox profile
  applies to the process. In a [test](decisions/0267-snapshots-on-macos.md) with 20,000 modified
  states, three ended the process, and the framework refused the others or continued. Restore only
  snapshots whose origin you trust.

A guest can end its own VM process with a write to a register of the interrupt controller that
Hypervisor.framework does not support. Other VMs are not affected.

For tenants who do not trust each other, use Linux and a jail.

## A family of forks is one tenant

`kiln fork` creates clones that resume from the parent's current state. They share a great deal:

- **Memory.** A page is shared until one of the VMs writes to it. From the time that a write takes,
  a guest can tell whether a page is shared. From the time that a read takes, it can tell whether
  another guest has just read that page.
- **The jail.** A clone has its parent's user, root directory, control group and filters
  ([0058](decisions/0058-a-forked-vm-is-a-forked-process.md)). If one of them escapes its VM, it can
  reach the others.
- **Secrets.** Every clone has everything that was in the parent's memory: keys, tokens, sessions
  and passwords. The guest kernel [reseeds its random number
  generator](decisions/0056-how-a-guest-learns-that-it-is-a-copy.md), but a key that a program
  generated before the fork is the same in every clone. The same applies to keys on the disks, such
  as SSH host keys: whoever controls one clone [can impersonate the
  others](snapshots.md#identity-of-a-copy).

Therefore **never fork one tenant's VM for another tenant,** and keep secrets out of any VM that is
to be a template. Give secrets to each clone after the fork.

**The same applies to VMs restored from one snapshot.** VMs restored with `--load lazy` share the
snapshot's pages in host memory, and all of them have the secrets in those pages. They can run in
separate jails. A template without secrets can serve several tenants, but the tenants must not share
its pages:

- **Give each tenant its own copy of the snapshot's files**, including those of its parent snapshots
  and disks. The host's page cache belongs to the inode, so VMs of different copies share no guest
  memory. A reflink copy (`cp --reflink=always`, on XFS or Btrfs) is sufficient and takes no
  additional disk space at first. A hard link or a bind mount is not sufficient.
- Or restore with `--load eager`, which gives each VM its own copy of the whole guest memory.

Otherwise, each tenant can learn which pages of the template the others read, such as the pages of a
cryptographic library while it is in use
([0096](decisions/0096-tenant-boundary-of-shared-host-memory.md)).

## Untrusted files and servers

**A snapshot, an overlay or a disk image is data, not host code.** Kiln validates everything that it
reads from them, and an invalid file results in an error. However, a snapshot is a whole machine:

- It contains the guest's memory, including any secrets in it. The files are not encrypted. `kiln`
  creates them accessible to their owner only. A program that uses the API creates the files itself,
  and must set their permissions itself.
- It contains the VM spec, which names host files: disks, sockets and tap devices. **A restored VM
  opens them with the rights of whoever restores it.** Before you restore a third-party snapshot,
  examine its spec with `kiln snapshot inspect`, or restore it in a jail, where there is nothing
  else to open.
- Checksums detect corruption, not deliberate tampering. If others can write to your snapshot
  storage, sign the snapshots yourself.

**An image in another format** than raw can name further files, such as a backing file. Kiln opens
only files that the spec lists in `referenced_files`, and never one that only the image names
([0196](decisions/0196-foreign-image-formats.md)). Kiln reads the tables of the image before the
confinement of the process, in code without `unsafe`, with limits for time and memory.

**A memory server** can supply wrong guest memory and thereby take over the guest. It learns no
address in Kiln's process. It cannot change memory that it has already provided, unless it changes
the backing files before Kiln has read them. If it reports a failure or stops responding, the VM
terminates with an error and the host is unaffected
([0053](decisions/0053-the-memory-server-protocol.md)).

After a restart of the server, the VM connects to the same path again. The new server names the
memory that it serves, and a VM with other memory terminates. This protects against mistakes, not
against a malicious server, which can name any memory. The thread that connects may open Unix
sockets for this purpose, like the thread of a disk server
([0229](decisions/0229-memory-server-restarts.md)).

**A disk server** controls the content of its disk, and thereby usually the guest. The same applies
to a server that provides only the layers of a disk
([0236](decisions/0236-disk-layers-from-a-disk-server.md)). Kiln validates every message, and the
header and the map of each layer. The server cannot take a part back that the guest has already
read, but it can write to its own file at any time. If the server stops responding, only reads of
missing parts wait, up to a time limit ([0158](decisions/0158-disk-server-protocol.md)). Do not give
a guest write access to the directory of the server's socket: the guest could replace the socket
with a link to another one.

**The kernel, the initramfs and the arguments** that a VM boots are part of the guest, and are
equally untrusted. On aarch64, Kiln decompresses a compressed kernel in the confined loader thread.
The size in its header and the RAM limit the output
([0191](decisions/0191-compressed-aarch64-kernels.md)). Before the confinement, Kiln reads the
headers of these files, and the command line in a [unified kernel
image](decisions/0247-unified-kernel-images.md). It does not verify the signature of such an image.

## Container images

[`kiln run IMAGE`](oci-images.md) downloads and converts an image before the VM starts
([0200](decisions/0200-oci-images.md)). The image and the registry are untrusted:

- **The digest identifies the content.** Kiln checks every document and layer against it. Only the
  step from a tag to a digest depends on the registry, so a compromised registry can provide another
  image for a tag, but not for a name with a digest. Kiln does not verify signatures.
- **The process with the network decompresses nothing.** It connects to the registry and to servers
  to which the registry redirects it. On hosts with Landlock, it can open only the files for the
  resolution of names. A registry can cause HTTPS requests to addresses in your network by a
  redirection, but it does not receive the responses.
- **The process that decompresses the layers has no network, no credentials and no access to
  paths.** Its memory, its CPU time and the size of the disk are limited. A layer that exploits a
  defect in the decompression can change only the disk of this image.
- **Credentials** are sent only to the registry in the name, and to the token server that it names.
  A redirection to another server does not carry them. No connection uses plain HTTP, except to
  registries on loopback addresses and with `--plain-http`.
- **The host never mounts the disk.** Links, device nodes and set-user-ID files in an image have an
  effect only in the guest.

The following remain your responsibility:

- **The environment of a program** can contain secrets. They are in the memory of the guest, in its
  snapshots, and in the directory of a background VM. The same applies to the
  [metadata](metadata.md), which the record of the VM contains.
- **`kiln run` has your rights.** The VM process is confined, but it is not in a jail. For untrusted
  programs of several tenants, create the spec with `kiln image spec`, and use it in a
  [jail](jail.md).
- **VMs of one image share its disk**, and so its pages in the page cache of the host
  ([side channels](#side-channels)).

## API access

An API client can create a VM from any file that the VM process can open, write snapshots anywhere
that the client can, and read the console. The API has no roles. **Access to a VM's socket is access
to the user that the VM runs as.**

- File permissions restrict the socket to that user.
- `kiln expose` serves the API on a network, only to clients whose certificate is signed by the
  authority that you name. Each of them can do everything, including reading all guest memory and
  running commands through the [guest agent](guest-agent.md)
  ([Reaching a VM over the network](remote-access.md)). A client without a certificate reaches only
  the TLS code, in a process that has its own filters and no guest.
- A client can attach a [debugger](debugging.md), which reads and changes all memory and registers
  of the guest. The page tables that it uses belong to the guest, so Kiln checks every address in
  them and limits the work. The vCPU threads may therefore set breakpoints (`KVM_SET_GUEST_DEBUG`),
  which affects only their own guest.
- A client can terminate the VM, and nothing stops it from requesting so much that other clients
  have to wait.

## Networks

- **`--net`** gives a VM its own network behind address translation. Other VMs and other hosts
  cannot reach the guest, and the guest cannot send from a source address other than its own.
  A guest can occupy at most an eighth of the host's table of [tracked
  connections](networks.md#limit-of-connections).
  However, **the guest can reach the host and everything that the host can reach**, such as services
  on the local network or a cloud's metadata service, unless [`reach`](networks.md) restricts it.
  The VM process enforces this restriction. It therefore holds against the guest, but not against an
  attacker who has gone on from the guest to take over that process. If the list contains [domain
  names](networks.md#domain-names), this process also parses the DNS queries of the guest and the
  responses, with code that is fuzzed. A name grants access to its addresses, and therefore to every
  other site at the same addresses.
- **`metadata`** is readable by [all programs in the guest](metadata.md), and is stored as plain
  text in every snapshot. The VM process parses the guest's metadata requests, with code that is
  fuzzed. When `metadata` is in use, nothing that the guest sends to 169.254.169.254 leaves the VM,
  except in a VLAN.
- **`backend = "user"`** passes the guest's frames to passt, a separate process with the user's
  rights, or those of `nobody` if Kiln runs as root. passt confines itself with namespaces and a
  system call filter. The guest cannot reach the host's loopback interface, and other hosts reach
  only ports that are published on an address other than 127.0.0.1. `reach` applies here too. With
  `socket`, these restrictions depend on the options of the passt process that you start. On macOS,
  [gvproxy](#vms-on-macos) takes the place of passt.
- **A tap device** that you name is yours to protect. Kiln forwards the guest's traffic to it
  unmodified.
- **Offload requests** of the guest are validated before a frame reaches the host kernel. Kiln drops
  a frame whose checksum position is outside the frame, or whose segmentation is impossible. With
  `vhost = true`, only the kernel validates them.
- **`vhost = true`** lets the host kernel read the queues of the guest itself. A guest that exploits
  a defect in vhost-net gains the rights of the kernel, and not only those of the confined Kiln
  process. For untrusted guests, leave it at `false`, the default.
- **vsock** reaches a program on the host only if you listen on the VM's socket for that port.

## Traces, metrics and logs

- **The [export of traces](tracing.md) uses a separate process.** Its system call filter permits
  only stream sockets, and Landlock limits TCP connections to the port of the collector. No thread
  of the VM process can create a TCP connection on hosts whose Landlock has rules for TCP.
- **A compromised VM process can send false spans** to your collector, even as part of the traces of
  other VMs. It cannot read the headers for the collector, which only the exporter keeps.
- **A compromised VM process can report false [metrics](metrics.md)** about its own VM. `kiln metrics`
  leaves out samples of other VMs and invalid lines, which would make Prometheus refuse the metrics
  of all VMs.
- **Log messages can contain text from the guest.** Kiln escapes control characters, and limits the
  length and the number of messages.

## Shared directories

A [shared directory](shared-directories.md) gives the guest access to host files. The requests are
handled by a separate process for each directory
([0099](decisions/0099-shared-host-directories.md)):

- **The process can access only that directory.** Landlock enforces this, and `chroot` too if Kiln
  runs as root. If the host supports neither, Kiln refuses the VM. On [macOS](#vms-on-macos), a
  sandbox profile replaces both. The process has no access to guest memory, the VM's disks or the
  network, and on Linux a system call filter of its own.
- **The VM process receives only the regular files that the guest has opened**, with the same access
  mode, and transfers their content itself. It cannot open files
  ([0148](decisions/0148-direct-access-to-shared-files.md)).
- **The server does not follow symbolic links.** The guest receives the target of a link and
  resolves it itself.
- **The guest cannot create device nodes or set-user-ID files**, which would give rights to other
  users of the host. The only exception is the character device 0:0, the whiteout of an overlay file
  system, which no driver serves.
- **Extended attributes of the guest have no meaning on the host.** The server stores `security` and
  `trusted` attributes under `user.kiln`, and does not show those of the host to the guest
  ([0147](decisions/0147-extended-attributes-in-shared-directories.md)).
- **`read_only`** is enforced in the server and by Landlock.

The following remain your responsibility:

- **The contents of a writable directory are guest output.** Do not run programs from it on the
  host, and do not follow its links. A Git repository in it can contain hooks and configuration that
  run commands.
- **If Kiln runs as root without a jail, the guest can read and write every file in the directory**,
  whoever owns it, and create files that belong to any user.
  [Run Kiln in a jail](#what-you-have-to-do) to limit the guest to the files of one user.
- **The guest can fill the file system** of the directory. Use a quota or a file system of its own.
- **All VMs of a family of forks write to the same directory**, as do all VMs restored from one
  snapshot unless each gets its own path.

## vhost-user devices

The back end of a [vhost-user device](vhost-user.md) maps the guest memory and serves the queues of
the guest itself ([0139](decisions/0139-vhost-user-devices.md)):

- **It is trusted with the guest.** It can read and change the whole guest memory.
- **The guest attacks it directly**, without a check by Kiln. A guest that takes over a back end has
  its rights, not only those of the confined Kiln process. Confine each back end, and do not share
  one between tenants.
- **It is not trusted with Kiln.** Every message is validated, and every wait has a time limit. The
  code is fuzzed. The back end cannot shrink the guest memory, which would crash the VM process, and
  the messages reveal no address of that process.
- **A wrong [write log](vhost-user.md#write-log) only harms the guest of the back end.** The next
  snapshot then contains outdated memory, which the back end could also write itself.
- **A snapshot contains the [state of a back end](vhost-user.md#snapshots)**, which Kiln limits in
  size and passes on without a check. A back end must validate the state before it loads it, because
  a snapshot can come from another host.
- **A back end can stop its own device.** A pause and a snapshot of the VM then wait until their
  time limit. The other devices are not affected.

## PCI devices of the host

A guest controls a [PCI device of the host](pci-passthrough.md) without a check by Kiln
([0203](decisions/0203-pci-passthrough.md)):

- **The IOMMU isolates the device.** The device can access only the memory of its VM, and not the
  registers of other devices. The host kernel accepts only complete IOMMU groups, and only hosts
  with interrupt remapping.
- **The device itself is not isolated from the guest.** A guest may be able to change its firmware
  or its stored data. Both remain after the VM has ended. A device with modified firmware attacks
  the next VM or the host.
- **Kiln limits the configuration space.** The guest cannot move the device on the bus of the host,
  put it to sleep or create virtual functions. The values that Kiln reads from the device are
  untrusted, because the guest may control its firmware.
- **The memory of a guest never reaches the next one through DMA.** Kiln resets the device and ends
  its access to the memory before the memory is returned to the host.

## Side channels

VMs share processors, and Kiln cannot undo what the hardware does. The host kernel provides the
available defences, and Kiln disables none of them. The following are your responsibility:

- **Threads of one core** can learn a lot about each other. For VMs of different tenants, disable
  simultaneous multithreading, or ensure that no two of them share a core. The argument `nosmt` of
  the host kernel disables it permanently, and `echo off > /sys/devices/system/cpu/smt/control`
  until the next restart.
- **Memory merging** reveals to a guest what other guests have in memory. Kiln never requests it.
  Nevertheless, leave `/sys/kernel/mm/ksm/run` at 0.
- **The page cache.** VMs restored from the same files with `--load lazy` map the same host pages,
  and can detect each other's reads from the CPU cache. VMs that share a disk image do not map its
  pages. However, the time that a disk read takes shows whether the block was in the host's page
  cache, and thus whether another guest has recently read the block. VMs that share the image of a
  [pmem device](pmem.md) do map the same pages. Give each tenant its own copy of all of these.
- **Processor vulnerabilities.** No file in `/sys/devices/system/cpu/vulnerabilities` should report
  `Vulnerable`. Let the firmware or the early boot of the kernel load the current microcode.
- **Huge pages with instructions.** On some Intel processors, a guest can stop the whole host with a
  machine check ([iTLB multihit](https://docs.kernel.org/admin-guide/hw-vuln/multihit.html)). By
  default, KVM prevents this on affected processors, and splits huge pages from which a guest
  executes code. Do not set the parameter `nx_huge_pages` of the module `kvm` to `off` or `never`
  there. The cost for guests with huge pages has not been measured with Kiln.
- **Rowhammer.** Frequent accesses to DRAM can change bits in adjacent rows, which may belong to
  another VM or to the host. Neither Kiln nor the kernel prevents this. Like
  [Firecracker](https://github.com/firecracker-microvm/firecracker/blob/v1.19.0/docs/prod-host-setup.md#use-memory-with-rowhammer-mitigation-support),
  Kiln recommends ECC memory with Target Row Refresh. Both make an attack harder, but do not exclude
  it.

`kiln doctor` checks SMT, memory merging and processor vulnerabilities. It also shows whether the host
has swap space on a disk, to which guest memory can be written.

## What you have to do

For untrusted guests, do all of the following. For your own guests, apply what you like.

1. **Run each VM with [`kiln jail`](jail.md), under its own user and group,** which nothing else on
   the host uses. Two VMs that run as the same user can reach each other's process. `kiln run` and
   `kiln create` also use system call filters and Landlock, but they have your rights and see your
   files.
2. **Put it in a control group with limits:** `--cgroup` with `--cgroup-limit memory.max=…`,
   `pids.max=…` and `cpu.max=…`. The memory limit must cover the guest, plus some overhead for Kiln.
3. **Put nothing in its root directory that the guest must not have.** Never place the same file in
   the root directories of two tenants if either can write to it.
4. **Never share a family of forks between tenants,** and give each tenant its own copy of the
   snapshots and disk images that its VMs use.
5. **Keep the host up to date:** kernel, microcode and Kiln. `kiln doctor` reports what the host
   lacks.
6. **Protect snapshots as you protect the secrets in them,** even after the VM is gone.
7. **Treat all guest output as hostile:** its console, its files, and its vsock and network traffic.
   `kiln ps` and similar commands show names without control characters. `kiln console`, `kiln exec`
   and `kiln attach` pass through everything that the guest writes, which can control your terminal.
   `kiln cp` from a guest writes only to the destination that you name, but links may lead anywhere
   once you follow them.
8. **Limit the size of guest data.** A copy from a guest is unlimited by default, and can fill the
   file system of the host. Set `kiln cp --max-size`, or the maximum size in the
   [SDKs](guest-agent.md#size-limits). The SDKs keep at most 16 MiB of the output of a command in
   memory, unless the program changes this limit. The shell has to limit the output of `kiln exec`,
   for example with `head -c`.

## Reporting vulnerabilities

See [SECURITY.md](../SECURITY.md). Any bug that lets a guest do more than this page describes is a
vulnerability, even if the next layer of defence stops it.
