# Error codes

Every error that Kiln reports has a code. A code never changes its meaning and is never reused.
`kiln explain <code>` prints the entry from this page.

The first two digits give the category of a code: `01` host, `02` spec, `03` VM state or name, `04`
devices and their files, `05` snapshots, forks and migration, `07` the request itself, `08` jailer,
`09` guest and guest agent, `10` network connections, `11` container images, and `99` bugs in Kiln.

## KILN-E0101

**Permission to use KVM denied**

Kiln runs guests with KVM, through the device file `/dev/kvm`. The file exists, but the user that
runs Kiln is not permitted to open it. On most distributions, members of the group `kvm` are.

Add the user to the group, then log in again, because group membership is read at login:

```
sudo usermod -aG kvm $USER
```

A container also needs the device passed in, for example with Docker's `--device /dev/kvm`.

On a Mac, the program needs a signature with the entitlement `com.apple.security.hypervisor`. The
releases have one. [Sign a program](macos.md#build-from-source) that you have built yourself.

## KILN-E0102

**KVM is not available on this host**

There is no `/dev/kvm`. Either virtualization is disabled on the processor, or the kernel module is
not loaded, or this host is itself a VM and its hypervisor does not allow nested virtualization.

Load the module for your processor, and check the kernel log:

```
sudo modprobe kvm_intel    # or kvm_amd
sudo dmesg | grep -i kvm
```

If the log says that virtualization is disabled, enable VT-x or AMD-V in the firmware settings. In a
cloud, choose a bare-metal instance or one that allows nested virtualization.

On aarch64, KVM is a part of the kernel, which must start in the exception level EL2. In a VM, this
requires nested virtualization.

On a Mac, Kiln uses Hypervisor.framework instead of KVM, and requires Apple silicon and macOS 26 or
later.

## KILN-E0103

**KVM on this host lacks a feature that Kiln needs**

The error names the missing feature. The host kernel is too old, or was built without it. On an
aarch64 host, `KVM_DEV_TYPE_ARM_VGIC_V3` means that the processor has no GICv3 interrupt controller,
which Kiln requires. `KVM_CAP_HYPERV_SYNIC2` and `KVM_CAP_HYPERV_ENFORCE_CPUID` are necessary only
for a VM with `cpu.hyper_v = true`: remove this setting, or use Linux 5.14 or newer with
`CONFIG_KVM_HYPERV`.

Run a newer kernel from your distribution. If you build your own, compare its configuration with
your distribution's.

On a Mac, no version of the system has the feature. Use the alternative in
[Missing features](macos.md#missing-features), or a Linux host.

## KILN-E0104

**The host is short of resources**

The host refused to give Kiln memory, a thread or a file. The error says which. `Too many open files`
means the limit of the process, and `Too many open files in system` the limit `fs.file-max` of the
host. Kiln reports this code for any operation that fails for this reason, such as opening a disk.
After a failed request to a running VM, such as a fork or a snapshot, repeat the request once the
resource is back.

- Memory: give the VM less with `--memory`, or stop something else. In a control group, raise its
  limit.
- Huge pages: with `memory.huge_pages = "reserved-2MiB"`, the pool of the host needs a free page for
  each 2 MiB of the guest. [Reserve more](memory.md#huge-pages), or use `transparent`.
- Files: raise the hard limit on open files, which `ulimit -Hn` shows. The process of a VM raises
  its soft limit to this value.
- Threads: raise the task limit of the control group or of the user. `ulimit -u` shows the latter.
- Storage: if an overlay lacks the last writes of the guest after a stop or a removal of the disk,
  free some space, and check the storage for errors. The overlay contains all writes that the guest
  has flushed.
- Lost data: if a disk or a pmem device `may lack writes of the guest` after a stop, a flush of the
  guest or a sync for a snapshot has failed. Follow [these steps](disks.md#failures) before the next
  start.
- Devices of a running VM: if the log contains `the … device of the guest waits, because the host has
  no resources for it`, the message names the cause. `No space left on device` means the limit
  `fs.epoll.max_user_watches`, and not the storage. The requests of the guest wait, and the device
  continues within a second after the resource is back.
- Requests to a VM: `the process of the VM already serves 40 event streams` or `16 requests that wait
  for a pause` means that too many clients use [the API](api.md#requests) of this VM at once. End
  some of the programs that follow the VM, and repeat the request.
- The processor: `Device or resource busy` at the creation of a VM means that another hypervisor,
  such as VirtualBox, uses the virtualization of the processor. Stop it.

## KILN-E0105

**Kiln cannot set up io_uring for a disk**

The host permits io_uring, a Linux interface for disk I/O, but the kernel refused the queues for
this disk. The message contains the error of the kernel. A common cause is a lack of memory. In
containers, a seccomp profile can also permit only a part of the interface. Kiln needs
`io_uring_setup`, `io_uring_enter` and `io_uring_register`.

A host that forbids io_uring entirely does not cause this error. Disks then use
[synchronous I/O](operations.md#hosts-without-io_uring).

## KILN-E0106

**The API socket cannot be created**

`kiln serve` creates a Unix socket for its clients, and the host refused. The error says why.

- If another process is already serving on the socket, choose another path, or end that process. A
  socket left behind by a killed process is not a problem: Kiln replaces it.
- If something else exists at the path, such as a regular file, Kiln leaves it alone.
- The directory must exist, and the user that runs Kiln must have write access to it.
- The path can be at most 100 bytes long on Linux, and 98 bytes on macOS. Unix sockets have a limit
  of 108 and 104 bytes, and Kiln first creates the socket under a longer temporary name.

## KILN-E0107

**The VM directory cannot be used**

Kiln keeps a directory for each VM in `$XDG_RUNTIME_DIR/kiln`. If that variable is not set, it uses
`/run/kiln` on Linux, and `~/.local/state/kiln` on macOS. The host refused access to a file there,
and the error says which file and why.

On Linux, only root can use `/run/kiln`. As another user, either log in so that the variable is set, as `ssh`
and most desktops do, or set it to a directory that only you can read. `sudo` and `su` preserve
neither your environment variables nor your VMs.

Each background VM also has a record on the disk, from which Kiln creates the directory again after
a restart of the host. Two messages concern this record:

- **"cannot use the record"**: the file is damaged, or a later version of Kiln wrote it. Kiln does
  not change it. Use the later version, or restore the file from a backup. `kiln rm NAME` removes
  the VM, with its data if it is from a container image. If several records are damaged, delete the
  files of those VMs that you do not need, because Kiln does not know which VMs share data.
- **"still runs in process N"**: something has removed the runtime directory while the VM was
  running. `systemd` does this when the user has logged out. No command can reach the VM. Shut the
  guest down with `kill N`, and start the VM again. `loginctl enable-linger` prevents the removal.

## KILN-E0108

**The VM process did not start**

A background VM runs in its own process. That process exited before it could accept requests, or
never became ready to accept them. The error includes the last output of the process.

If that output contains an error code, `kiln explain` gives more detail. If the host has no memory
or time to spare for another process, stop something else first.

## KILN-E0109

**The host kernel has an unsupported page size**

Kernels for aarch64 have pages of 4, 16 or 64 KiB. Kiln requires pages of 4 KiB, because its
snapshots and its records of changed memory have this unit. `getconf PAGESIZE` prints the page size
of the running kernel.

Boot a kernel with pages of 4 KiB. Most distributions install one by default, and offer larger
pages as a separate package, such as `kernel-64k` on Red Hat Enterprise Linux and
`linux-generic-64k` on Ubuntu. The page size of the guest kernel can differ from that of the host.

## KILN-E0201

**The spec has an unknown field**

Kiln does not know a field of this name at this position. This is an error because a typo would
otherwise be ignored, and the VM would run without the requested setting.

The error suggests the most similar known field. `docs/INTERFACE.md` lists all fields.

## KILN-E0202

**The guest has too little memory to boot**

The kernel, its initramfs and the kernel command line must fit in guest memory together, and the
kernel needs room to unpack an initramfs.

Give the guest more memory, for example `--memory 512MiB`, or use a smaller initramfs.

## KILN-E0203

**The kernel cannot read its whole command line**

The command line is longer than this kernel reads, or contains a zero byte, at which the kernel
stops reading.

Most kernels read 2047 bytes. Shorten the command line, and put whatever init needs in a file on a
disk.

## KILN-E0204

**The spec is not valid TOML or JSON**

The file or request cannot be parsed. The error gives the line and what was expected there.

A file whose name ends in `.json` is parsed as JSON, and any other file as TOML. In TOML, strings
must be quoted. A table header such as `[boot]` starts a section that contains everything up to the
next table. Top-level fields of the VM, such as `name`, must come before the first table.

## KILN-E0205

**A spec field has an invalid value**

The error names the field and the allowed values. In a
[change to a running VM](api.md#changes-to-a-running-vm), the ID of a device is part of the field
name, so an unknown ID has this code too. So does an argument of a command that does not fit the
others, such as a `kiln cp` between two paths of the host.

Sizes need a binary unit, as in `"512MiB"`. The JSON Schema printed by `kiln config schema` has the
rules for every field, and many editors can use it to check a spec as you write it.

## KILN-E0206

**A required spec field is missing**

The error names the field. Only a few fields have no default, mainly those that name a resource of
the host: the kernel or the firmware to boot, the path of a disk, the tap device of a network card,
and the socket of a vsock device or of a vhost-user device. A command such as `kiln run` chooses the
vsock socket itself, but a client of the API must name it.

Add the field to the spec, or pass the corresponding flag on the command line.

## KILN-E0207

**The spec file cannot be read**

The error gives the reason the host reported.

Check the path, and that the user that runs Kiln has read access to the file.

## KILN-E0301

**The VM state does not allow this operation**

A VM is created, runs, can be paused and resumed, and stops. Only a created or stopped VM can be
started, only a running VM can be paused or asked to shut down, and only a paused VM can be resumed.
Nothing changed.

Requesting the state that the VM is already in is not an error, so a request can safely be retried
if its response was lost. The error gives the current state of the VM.

## KILN-E0302

**No VM has this name**

The name may be mistyped, the VM may have been deleted, or it may belong to another process. Each
process has one VM and its own socket.

`kiln ps` lists the background VMs of the current user. It does not list those of other users, so a
VM that was created with `sudo kiln` also needs `sudo` in later commands. The name of a VM on
another host is its URL, such as `https://10.0.0.2:7443`. See [Remote access](remote-access.md).

In the API, `GET /v1/vms` lists the VM of the process. If your VM is not listed, send the request to the socket
of the process that has it.

## KILN-E0303

**The process already has another VM**

Each VM has its own process, so that a guest that escapes its VM does not gain access to another. To
create another VM, start another `kiln serve` with a different socket.

Creating the same VM twice is not an error: the second request returns the existing VM. It counts as
the same VM only if every field of its spec is identical.

## KILN-E0304

**The name prefix matches several VMs**

A VM can be referred to by a prefix of its name, if no other name starts with that prefix. This
prefix matches several VMs, which the error lists. Nothing was done.

Type more of the name. A full name always refers to that VM, even if other names start with it.

## KILN-E0305

**A VM with this name already exists**

Names are unique per user. The other VM may be stopped: a stopped VM is kept until it is removed, so
that you can find out why it stopped and start it again.

`kiln ps` lists all VMs. Choose another name, remove the other VM with `kiln rm`, or omit the name
and let Kiln generate one.

## KILN-E0306

**The VM process is gone**

The process exited without being asked to. Someone may have killed it, the host may have run out of
memory, or Kiln has a bug. The VM is stopped, and any data that its guest had not written to disk is
lost.

`kiln logs --kiln` shows the last output of the process, and the host journal shows whether the
kernel killed it: `journalctl -k | grep -i kill`. Start the VM again with `kiln start`, or remove it
with `kiln rm`. For a VM of `kiln jail` or `kiln serve`, the output is where its standard error goes,
such as `journalctl --unit kiln@web` for a [systemd service](operations.md#systemd).

If the output says that an allocation failed, the host refused memory to the process. Free memory on
the host, or raise the limit that applies to the process, such as `LimitDATA=` in a systemd unit.

If the output says "Kiln crashed", this is a bug in Kiln. Please report it, with the whole message
and what the VM was doing. If a guest can trigger it, it is a vulnerability: report it privately, as
described in [SECURITY.md](../SECURITY.md).

If the process exited without any message, and the journal has a `type=1326` line for it, a thread
attempted something that Kiln never does, and was killed. Report this in the same way: a guest may
have tried to escape its VM.

## KILN-E0307

**The VM process does not respond**

The process exists, but it did not respond in time, did not exit, or sent a response that Kiln does
not recognise. It may be busy, stopped by a debugger or a signal, or running another version of
Kiln. A guest that has escaped its VM could also cause this.

The process serves at most 64 connections at once, and further commands wait. If many programs use
the API socket at the same time, end some of them.

Try again. If the problem persists, look at [the state of the
process](monitoring.md#kilnvmunresponsive): it may wait for storage that hangs. To end it, find the
PID, recorded as `process.id` in the file `vm.json` in the VM's directory under the [runtime
directory](INTERFACE.md#files). Kill the process with `kill -9`, then remove the VM with `kiln rm`.

## KILN-E0308

**The VM has no console**

The VM's spec sets `serial.output = "none"`. Guest output is discarded, and there is nothing to
attach to.

Recreate the VM without that line. `kiln console` and `kiln logs` will then have its console. A
guest with vsock can also be reached over vsock.

## KILN-E0309

**The console has no room for more clients**

Up to 16 clients can use a VM's console at once. All of them see the same output, and input from any
of them goes to the guest.

Close a client that is not needed. A program that only needs to read the guest's output can read the
log file shown by `kiln logs` instead.

## KILN-E0310

**The VM has no balloon**

Only a VM whose spec has a `balloon` can return memory to the host while it runs. A balloon cannot
be added later, because the guest probes for devices at boot.

Recreate the VM with `balloon = {}` in its spec, or with `--set balloon.size=0B`. Either setting on
its own makes the guest report which memory it is not using.

## KILN-E0311

**The VM has no vsock device**

A client requested a connection to a program in the guest, but the VM's spec has no `vsock`. A vsock
device cannot be added later, because the guest probes for devices at boot.

Recreate the VM with `vsock = { cid = 3 }` in its spec, or with `--vsock cid=3`.

## KILN-E0312

**The VM does not support hotplug**

A client added or removed a device of a running VM whose spec does not allow this. The guest needs
hotplug slots from its boot, and the process of the VM needs a seccomp filter that allows new
threads.

Recreate the VM with `lifecycle.hotplug = true` in its spec, or with
`--set lifecycle.hotplug=true`.

A [vhost-user device](hotplug.md#adding-a-vhost-user-device) also needs guest memory that its back
end can map. Recreate the VM with `memory.shared = true` as well.

## KILN-E0313

**A device does not exist**

A client removed a device or replaced the layers of a disk, and the VM has no device of this kind
with the ID in the request. The error lists the existing IDs. The guest may have released the device
already, after an earlier request or by itself.

`kiln inspect` prints the devices of a VM. [The event stream](api.md#events) reports the devices
that the guest has released.

## KILN-E0314

**A device already exists**

A client added a device with an ID that another device of the VM has, or repeated a request with a
different spec. The ID of a shared directory is its tag.

Choose another ID, or remove the existing device first.

## KILN-E0315

**A debugger is attached to the VM**

A debugger controls when the guest runs. Until it detaches, the VM cannot be started or resumed by
other clients, and a second debugger cannot attach. Snapshots, crash dumps, forks, migrations and
changes of the devices are not possible either.

Continue the guest in the debugger, or detach the debugger with `detach` or `quit`. The end of
`kiln debug` also detaches it. See [debugging.md](debugging.md).

## KILN-E0316

**The deadline of the VM has passed**

The VM has a [deadline](deadlines.md), and no client has extended it in time. Until a client extends
or removes the deadline, the VM cannot be started, resumed or forked.

If this VM may run again, extend the deadline and then resume the VM:

```
kiln update web --set 'lifecycle.deadline={"after_ms":30000,"action":"pause"}'
kiln resume web
```

If a program extends the deadline as a lease, first check that no other host runs the same workload.

## KILN-E0401

**A disk cannot be opened**

The error gives the reason the host reported. The usual causes are a path that does not exist, and a
user without write access to the file. A disk is writable unless its spec says otherwise.

Check the path and the file's owner. A relative path in a spec file is relative to that file, and
one in a flag is relative to the current directory. If the guest does not need to write to the disk,
use `read_only=true`.

A disk with [`direct_io`](disks.md#direct-io) requires a file system with direct I/O. A tmpfs, such
as `/dev/shm` and often `/tmp`, does not support it. Move the file, or set `direct_io` to `false`. If
the message says that a passed file is open without `O_DIRECT`, the client has to open it with this
flag.

## KILN-E0402

**A disk is neither a file nor a block device**

A guest disk can be a regular file or a block device on the host. The path refers to something else,
such as a directory.

To give a guest the contents of a directory, first create a file system image from it:

```
truncate -s 1G disk.img
mkfs.ext4 -d directory disk.img
```

## KILN-E0403

**A disk is in use**

Another VM has the file open as a disk, and at least one of the two VMs would write to it. The
guests would corrupt each other's data. A block device can also be in use by the host: it may be
mounted, or part of a RAID array or a volume group.

A disk layer also stays in use briefly after its VM is forked, until it has been fully written to
storage. In that case, try again.

A stopped background VM keeps its disks until `kiln rm`, because `kiln start` can start it again. If
the error occurs in `kiln snapshot restore`, do not remove the original VM to free its overlay: the
guest has changed the disk since the snapshot. Create the snapshot with `--with-disks`, and choose a
new overlay with `--disk ID=overlay=FILE`.

Use `lslocks` to find the process, and `lsblk` to see how the host uses a device. Remove the other
VM, unmount the device, give each VM its own copy, or set `read_only=true` in both.

## KILN-E0404

**The tap device does not exist**

The spec names a tap device that does not exist in Kiln's network namespace. Kiln does not create
it, because nothing would be connected to its other end.

Create the device, and give the user that runs Kiln access to it:

```
sudo ip tuntap add dev tap0 mode tap user $USER
sudo ip link set tap0 up
```

If a device with that name does exist, it is in another namespace: start Kiln with `ip netns exec`.

## KILN-E0405

**A tap device is in use**

Another process, most likely another VM, has the tap device open. Two guests cannot share one. Kiln
waits for up to 500 ms for the other process to close it.

Create a tap device for each VM. If the guests must be on the same network, connect the devices with
a bridge.

## KILN-E0406

**The host does not let Kiln use a tap device**

The device exists, but the host denied access to it or to `/dev/net/tun`. The usual cause is that
the device belongs to another user.

Check the owner with `ip -details link show tap0`. Recreate the device for the user that runs Kiln:

```
sudo ip link delete tap0
sudo ip tuntap add dev tap0 mode tap user $USER
```

If the named device is of another kind, such as a bridge or a network card, specify a tap device
instead, and connect the tap device to it.

A network card with several `queues` requires a tap device with the flag `multi_queue`. The error
then says that the device has only one queue. Add the flag to the second command, or set `queues` to
1.

If `/dev/net/tun` does not exist, load the kernel module with `modprobe tun`. In a container, pass the
device to the container.

## KILN-E0407

**The vsock socket cannot be created**

Kiln creates a socket at the path given in the spec, through which programs on the host reach the
guest. The host refused. The usual causes are that a file already exists at the path, or that the
directory does not exist.

A socket left behind by a killed VM is not a problem: Kiln replaces it. If another VM is using the
socket, choose another path.

The path can be at most 100 bytes long on Linux, and 98 bytes on macOS, as for the
[API socket](#kiln-e0106).

## KILN-E0408

**The kernel or the initramfs cannot be read**

The error says which file it is, and why the host refused.

Check the path, and that the user that runs Kiln has read access to the file. A relative path in a
spec file is relative to that file, and one in a flag is relative to the current directory.

A VM can also stop with this error just after starting, because Kiln is still loading the files. Do
not modify them in place during this time: write a new file, and rename it over the old one.

## KILN-E0409

**The file is not a kernel that Kiln can boot**

On x86-64, Kiln boots an ELF file, such as `vmlinux`, or a Linux `bzImage` (3.8 or later) with a
64-bit entry point. On aarch64, Kiln boots the format `Image`. The file can be compressed with gzip
or Zstandard, also in the format EFI zboot. On both, the kernel can be in a [unified kernel
image](guest-distributions.md#unified-kernel-images). The error says what is wrong with this file.

`kiln kernel decompress` accepts only kernels for aarch64, on every host.

As [firmware](firmware.md), Kiln boots an ELF file with a PVH entry point, such as `CLOUDHV.fd` of
EDK2. `OVMF.fd` is a build for QEMU, and does not work. Firmware is available only for x86-64
guests.

`file <path>` identifies the file type. Distributions provide a suitable kernel at
`/boot/vmlinuz-<version>`. On x86-64, if the whole file is compressed, decompress it first. On
aarch64, this is necessary only for other formats, such as `xz`.

Kernels for aarch64 have pages of 4, 16 or 64 KiB, and a processor can lack one of these sizes. The
processors of Macs lack 64 KiB. Every processor that Kiln runs on supports 4 KiB.

## KILN-E0410

**The console output file cannot be opened**

The spec sends guest output to a file or a FIFO, and the host refused to open it. The error says
why. If the spec limits how much output the file keeps (`serial.keep`), the file system must support
holes, as ext4, XFS, Btrfs and tmpfs do.

Check that the directory exists, and that the user that runs Kiln has write access to it. A relative
path in a spec file is relative to that file, and one in a flag is relative to the current
directory.

## KILN-E0411

**A network for the VM cannot be created**

`--net` without a value, or a card with `backend = "automatic"`, makes Kiln create a network: a
namespace with a tap device, an interface pair to the host, and address translation rules. The error
says which step the host refused.

This requires the capabilities `CAP_NET_ADMIN` and `CAP_SYS_ADMIN`, which root has. Run Kiln as
root, or create a tap device once and name it. Using that device later requires no privileges:

```
sudo ip tuntap add dev tap0 mode tap user $USER
kiln run --net tap0 ...
```

If Kiln runs as root, the host kernel may lack a feature. Kiln needs nftables with address
translation and connection tracking (`CONFIG_NFT_MASQ`, `CONFIG_NFT_NAT`, `CONFIG_NFT_CT`,
`CONFIG_NF_CONNTRACK_MARK`), `veth`, and Linux 5.12 or newer.

A process in a jail cannot create a network. Create the network outside the jail and
[pass it with the request](INTERFACE.md#networks-of-the-client), or
[use a tap device](jail.md#networking).

## KILN-E0412

**A disk is empty**

The file or block device of a disk is smaller than 512 bytes, which is one sector. A guest could not
use it.

A network block device such as `/dev/nbd0` has no size until a server is attached to it: connect it
first, then start the VM. With a file, the usual cause is that it was created but never given a
size. Set one with `truncate -s 1G disk.img`.

## KILN-E0413

**The overlay of a disk cannot be used**

An overlay is a file that holds the guest's writes to a disk, while the disk's own file stays
unchanged. The message says what is wrong with this overlay. The common reasons are:

- It is another kind of file. Kiln creates an overlay only where there is no file or an empty one,
  and never overwrites anything else.
- It belongs to a disk image of another size.
- It is damaged, most often because a copy did not finish.
- It is the incomplete copy of a migration that failed. Delete it.

Check that `overlay` and `path` of the disk are not swapped, and that the two files belong together.
To start again from the unmodified disk, remove the overlay. The guest's writes are then lost.

If the overlay was frozen, its VM was forked. Other VMs may build on it, so no guest may write to it
any more. Append it to the disk's `layers`, and name a new file as `overlay`.

If the layers do not fit, one is missing, or they are in a different order from the spec that Kiln
showed for the VM after the fork.

A migration with `--copy-overlay` creates the overlay on the destination, and never replaces a file.
If the file exists there, move or delete it after you have checked that no VM needs it, or name
another path with `--disk disk0=overlay=PATH`.

A disk can have 16 layers, and each fork of a VM can add one.
`kiln disk merge --vm NAME --output FILE` merges them into one, even while the VM is running.

A restored VM must be given the overlay that it had, because the guest knows what it wrote. Give it
a copy taken at the time of the snapshot, for example with `--disk disk0=overlay=copy.overlay`.

If the snapshot includes the disk itself, the opposite applies: the restored VM needs an empty
overlay. By default, Kiln uses the location of the old overlay, and refuses if the old one is still
there. Name a new one with `--disk disk0=overlay=new.overlay`, or have the overlay deleted with the
VM with `--disk disk0=temporary_overlay=/var/tmp`.

## KILN-E0414

**A disk cannot have this size**

Without an overlay, the size of a disk is the size of its file or block device, even if that changes
while the VM runs. Kiln enlarges a file if the guest can write to it. It never shrinks anything,
because that destroys data, and it cannot resize a block device. The message gives the current size.

To enlarge a disk that is a block device, or that is read-only for the guest, first enlarge the
device or file, for example with `lvextend -L 20G volume`. Then ask Kiln for the current size.

To shrink a disk, start in the guest: reduce the space that it uses, for example with `resize2fs`.
Then shrink the file or block device, and ask Kiln for the new size.

A disk with an `overlay` or a `temporary_overlay` can be larger than its image, but not smaller, and
it can never shrink. The message gives the maximum size if the overlay does not have space for a
larger disk. Fork the VM to give it a new overlay, which has space for at least 1 TiB.

With [`direct_io`](disks.md#direct-io), the size of an image that the guest writes to must be a
multiple of the block size of the storage. Extend the image, which does not change the file system in
it:

```
truncate -s %4096 disk.img
```

## KILN-E0415

**A userspace network for the VM cannot be created**

A card with `backend = "user"` is connected to [passt](https://passt.top). Kiln starts it for each
such card, unless the card has a `socket`. On macOS, Kiln starts
[gvproxy](https://github.com/containers/gvisor-tap-vsock) instead. The message says why the program
did not start, or why the connection to the socket failed.

If it is not installed, install it. Kiln searches for it in `PATH`, and needs a version from
February 2024 or later:

```
sudo apt install passt
sudo dnf install passt
```

On macOS, [install gvproxy](macos.md#networks) 0.9.0 or later. Kiln refuses older versions, because
their control interface is open to the guest.

If the program cannot listen on a port, the port is in use, or it is below 1024 and Kiln does not run as
root. Publish another host port, for example `--net ports=8080:80`. A restored VM publishes the
ports that the saved VM had. If that VM is still running, give the restored one other ports with
`--net net0=ports=8081:80`.

If the card has a `socket`, check that passt runs, and that the user of the VM process may write to
the socket. Without `--one-off`, some versions of passt [crash between two
VMs](networks.md#connecting-to-a-running-passt). A jail contains no programs, so a jailed VM always
needs [a `socket`](networks.md#connecting-to-a-running-passt).

## KILN-E0416

**The spec names a file descriptor that was not passed**

A path such as `/dev/fd/5` in a spec, or as the tap device of a network card, stands for file
descriptor 5 of the caller. The command `kiln` must inherit it, for example from a shell:

```
kiln run --disk path=/dev/fd/5 -f vm.toml 5<>rootfs.ext4
```

- **`kiln start`** needs the same descriptors again as the command that created the VM.
- **`kiln snapshot restore`** needs a replacement for every descriptor of the saved VM, such as
  `--disk disk0=path=rootfs.ext4`. A layer such as `/dev/fd/5/disk-root` is a file in the snapshot
  directory that was passed as descriptor 5. Replace all layers of the disk, for example with
  `--disk disk0=layers=/snapshots/web/disk-root`.
- **`kiln snapshot restore --file`** needs every file that it names.
- **`kiln migrate`** cannot pass open files. Use a path at the destination.
- **An API client** sends each open file once with the first bytes of the request, in ascending
  order of the numbers. The SDKs do that.

## KILN-E0417

**The host does not offer what the CPU profile has**

The VM has a [CPU profile](cpu-profiles.md), and the message lists the CPU features of the profile
that this host's processor or KVM lacks. The guest would find them missing, so Kiln does not create
the VM.

- **For a level** such as `x86-64-v3`, choose a lower one, or name the missing features in
  `cpu.profile.without`.
- **For a profile from `kiln cpu common`**, run the command again with the profile of this host
  among its arguments. VMs with the new profile can run on all of the hosts.

If the processor has a feature and KVM does not offer it, a microcode or kernel update can be
missing. Within a VM, the outer hypervisor may hide it.

## KILN-E0418

**The host directory cannot be shared with the guest**

The `path` of a [shared directory](shared-directories.md) cannot be opened, or the file
server for it cannot be started. The message gives the tag of the share, the path and the cause.

- **No such file or directory, or not a directory**: `path` has to be an existing directory. Kiln
  does not create it.
- **Permission denied**: the user who runs Kiln needs read and execute permission for the directory.
- **The host has no Landlock**: Kiln cannot confine the file server to the directory. Enable
  Landlock in the kernel of the host, for example with the kernel argument `lsm=landlock,...`. `kiln
  doctor` reports its state.
- **The directory was opened with other flags**: a program that passes the open directory in a
  request to [add it to a running VM](hotplug.md#api) has to open it with `O_RDONLY | O_APPEND`, or
  without `O_APPEND` if the share is `read_only`. `kiln device add` and the SDKs do this.
- **The file server has exited**: its log message precedes this one, on the standard error of the VM
  process or in the journal.

A snapshot does not contain the files of a shared directory. To restore the VM on another host, copy
the directory there first, and pass its path if it differs:

```
kiln snapshot restore warm --share share0=/srv/data
```

## KILN-E0419

**The host does not offer nested virtualization**

The VM has `cpu.nested_virtualization = true`, and KVM on this host does not let guests run VMs
themselves.

- **On a physical host**, enable nested virtualization in KVM. All VMs on the host have to be
  stopped for this:

  ```
  modprobe -r kvm_intel && modprobe kvm_intel nested=1
  ```

  On an AMD processor, the module is `kvm_amd`. To keep the setting after a reboot of the host, add
  `options kvm_intel nested=1` to a file in `/etc/modprobe.d`. If KVM is built into the kernel, add
  `kvm_intel.nested=1` to the kernel command line.
- **In a VM**, the hypervisor below KVM may not support another level.

[Nested virtualization](nested-virtualization.md) describes the feature and its risk.

## KILN-E0420

**The host does not offer vhost-net to the VM**

A network card has `vhost = true`, and Kiln cannot use `/dev/vhost-net`. The message gives the ID of
the card and the cause.

- **No such file or directory**: load the kernel module with `modprobe vhost_net`. To load it at
  each boot, add a file with the line `vhost_net` to `/etc/modules-load.d`.
- **Permission denied**: the user that runs Kiln needs read and write permission. On most
  distributions, the device belongs to the group `kvm`.
- **In a jail**, `kiln jail` adds the device only if the host has it when the jail is created.
- **For a card that is added to a running VM**, the user that runs `kiln device add` or the SDK
  needs the permission, not the process of the VM.

Without `vhost = true`, Kiln serves the card itself. To restore a saved VM without vhost-net:

```
kiln snapshot restore web --net net0=vhost=false
```

## KILN-E0421

**A vhost-user back end cannot be used**

Another process, the back end, implements a device of the VM ([vhost-user devices](vhost-user.md)).
The message gives the ID of the device, the path of its socket and the cause:

- **Cannot connect to the back end.** The back end must listen on the socket before the VM is
  created or the device is added. Check that the process is running, and that the user of Kiln has
  write permission for the socket. In a jail, the socket must be below the root of the jail.
- **The back end lacks a feature,** or supports fewer queues than the spec requests. Check that the
  `type` of the device matches the back end, reduce `queues`, or update the back end. A back end
  without a [write log](vhost-user.md#write-log) cannot be used with `memory.track_changes`. One
  that cannot [save its state](vhost-user.md#snapshots) cannot be used with
  `lifecycle.panic_snapshot`.
- **The back end violated the protocol, or did not reply in time.** Its own log usually contains the
  reason. Many back ends serve only one connection, so also check that no other VM uses the socket.

To restore a saved VM with a back end on another socket:

```
kiln snapshot restore web --vhost-user vhost0=/run/disk.sock
```

## KILN-E0422

**The size of a writable pmem image is not a multiple of 2 MiB**

A guest maps a [pmem device](pmem.md) in units of 2 MiB. Writes to the part of the last unit beyond
the end of the image would be lost.

Extend the image. The file system in it does not change:

```
truncate -s %2M disk.img
```

A device with `read_only` accepts any size: the guest then reads zeros beyond the end of the image.

## KILN-E0423

**The disk server does not provide the image**

The spec has a [disk server](disks.md#disk-servers), a program that you supply to fetch the image of
the disk or [its layers](disks.md#layers-from-a-server). The message gives the ID of the disk, the
path of the socket and the cause:

- **Cannot connect to the disk server.** The server must listen on the socket before the VM is
  created or the disk is added. Check that the user of Kiln has write permission for the socket. In a jail, the socket
  must be below the root of the jail.
- **The disk server failed.** The message includes the text from the server, for example that it
  does not know the image.
- **The disk server did not respond** within `timeout_ms`, or violated
  [the protocol](disk-server-protocol.md).
- **The cache file cannot be used.** It must be a regular file or a block device, with exactly the
  size that the server announced.

If the guest was already running, the VM has stopped, because a read exceeded `timeout_ms` and
`on_timeout` is `stop`. With `on_timeout = "fail"`, the guest receives an I/O error instead, and the
VM continues.

## KILN-E0424

**The file for the crash dump after a panic cannot be used**

The message contains the path in `lifecycle.panic_dump` and the cause. Kiln opens the file when it
creates the VM:

- **The directory must exist**, and the user of Kiln needs write permission for the file. In a jail,
  the file must be below the root of the jail.
- **Each VM needs its own file.** Kiln locks the file for the life of the VM. A VM that is restored
  from a snapshot needs a new path if the original VM still exists, for example with `--set
  lifecycle.panic_dump=/var/crash/web2.core`.
- **It must be a regular file.** A passed file descriptor must be writable, and not open for
  appending.

## KILN-E0425

**The image of a disk cannot be used**

The disk has a `format` other than `raw`, or `kiln disk convert` reads such an image. The message
contains the cause:

- **The file does not have the format.** Kiln never guesses the format. If the message names another
  one, set it in `format`.
- **The image refers to another file**, such as a backing file. Kiln opens only files that you name.
  Check that the guest may read the file, and add its path to `referenced_files` of the disk, or
  specify `--referenced-file` for `kiln disk convert`. The name in the image selects the file with
  the same file name, so its directory is irrelevant.
- **The image names no format for its backing file.** Add it with `qemu-img rebase -u -F raw -b FILE
  IMAGE`, or with `-F qcow2`.
- **The image was not closed properly, or is marked as corrupt.** Repair it with `qemu-img check -r
  all IMAGE`. For a VMDK image, open and close it with the program that wrote it.
- **The file is one extent of a VMDK image.** Specify the file with the descriptor instead, and add
  the extents to `referenced_files`.
- **The image is a differencing VHD or VHDX image, or a VMDK delta disk.** Merge it into its parent
  with the program that created it.
- **The file is truncated or invalid.** Copy the image again from its source.
- **The image is encrypted, or needs another feature that Kiln does not have.** `qemu-img convert -O
  qcow2 IMAGE NEW` writes an image without it.

[Image formats](disks.md#image-formats) lists the supported features.

## KILN-E0426

**The host has no PCI device at this address**

A PCI device in the spec does not exist on this host. `lspci -D` lists the devices with their
addresses. An address can change if hardware is added or removed.

A VM in a jail can use only the devices that
[`kiln jail --host-device`](jail.md#pci-devices-of-the-host) names. Others do not exist in the jail.

The virtual functions of an SR-IOV device exist only after they were created, for example with
`echo 4 > /sys/bus/pci/devices/0000:01:00.0/sriov_numvfs`.

## KILN-E0427

**A PCI device is not ready for passthrough**

The device can be passed through, but the host has to release it first. The message contains the
commands:

- **The device is not bound to `vfio-pci`.** The host uses the device with its own driver. Before
  you bind it to `vfio-pci`, check that the host does not need it, for example for its network
  connection or its root file system.
- **Another device in the IOMMU group is still in use.** The IOMMU cannot isolate the devices of a
  group from each other. Bind all of them to `vfio-pci`.
- **The host has no active IOMMU.** Enable VT-d or AMD-Vi in the firmware settings. Linux enables an
  Intel IOMMU only with the kernel argument `intel_iommu=on`, unless the distribution has changed
  the default.

[PCI passthrough](pci-passthrough.md) describes the preparation of a host.

## KILN-E0428

**A PCI device cannot be passed through**

The kernel of the host or the device itself does not permit the use. The message contains the cause:

- **Another process uses the device.** Each device, and each IOMMU group without iommufd, belongs to
  one VM.
- **Permission denied.** The process needs read and write access to the files in `/dev/vfio`, and to
  `/dev/iommu` if it exists.
- **The device is a bridge, or is not a PCI device.** Only endpoints can be passed through.
- **The registers do not fit into the address space of the guest.** Pass fewer devices through to
  this VM, or reduce `memory.max`. A VM with UEFI firmware has only 480 MiB for registers if it has
  `memory.max`, a pmem device or `lifecycle.hotplug`.
- **Interrupt remapping is missing.** The kernel log contains `No interrupt remapping support`. A
  guest could then send arbitrary interrupts to the host.

## KILN-E0429

**The memory of the VM cannot be locked**

A PCI device accesses the guest memory without the processor, so the kernel must keep all of the
memory in place. The limit of locked memory of the process (`RLIMIT_MEMLOCK`) is lower than the
memory size of the VM.

Raise the limit with `ulimit -l unlimited`, or with `LimitMEMLOCK=infinity` in the unit of a systemd
service. A process with the capability `CAP_IPC_LOCK` has no limit, which includes root.

## KILN-E0430

**The guest memory exceeds the physical addresses of the guest**

A processor can only address memory up to a limit, for example 512 GiB with addresses of 39 bits.
The memory of the guest, its hotplug memory up to `memory.max` and the images of its pmem devices
follow each other in the address space, and the last of them ends above the limit. A CPU profile can
set a lower limit than the processor of the host (`address_bits`).

Reduce the memory or the images, or use a host with longer addresses. `lscpu` shows the limit of a
processor as the size of its physical addresses.

## KILN-E0431

**The directory for the snapshot after a panic cannot be used**

The message contains the path in `lifecycle.panic_snapshot` and the cause. Kiln creates the
directory and its files when it creates the VM:

- **The directory above it must exist**, and the user of Kiln needs write permission for it. In a
  jail, the directory must be below the root of the jail.
- **Each VM needs its own directory.** Kiln locks it until it contains a snapshot. A VM that is
  restored from a snapshot needs a new path if the original VM still exists, for example with `--set
  lifecycle.panic_snapshot=/var/crash/web2`.
- **The files in it must be regular files** that the user of Kiln can read and write. Kiln does not
  follow symbolic links there.

## KILN-E0501

**The saved VM cannot be restored here**

The saved VM state does not match its spec, or this host cannot resume it. The message says which
part is affected.

If it is the processor or a vCPU, this host lacks a CPU feature that was advertised to the guest, or
has a vulnerability that the guest was not told of. The message lists the features by the names that
Linux gives them. Restore the VM on a host with the same kind of processor as the one that saved it,
or a newer one from the same vendor, and with a kernel at least as new. `kiln cpu check SNAPSHOT`
makes this comparison on any host without a restore. A guest examines its
processor only at boot, so without this check it would resume and fail later, or go on without a
mitigation that it needs. New VMs can avoid this with a [CPU profile](cpu-profiles.md), which limits
them to what all hosts offer.

If it is the time stamp counter, this processor runs at a different frequency from the one the guest
knows, and cannot scale the counter. Most server processors can.

If the message says that the snapshot requires Linux or macOS, it was created on the other system.
The interrupt controllers of the two have different formats. Restore the VM on a host with the
system in the message.

If it is a disk, the file is longer or shorter than it was at the time of the snapshot. Give the VM
the disk as it was then, or a copy of it. If it is a network card, its tap device has a different
MTU, which you can change with `ip link set`.

Otherwise, the snapshot was modified after Kiln wrote it. Use an unmodified copy.

## KILN-E0502

**A snapshot of the VM is being written**

The VM is paused briefly for each snapshot. It can be paused by a request during this time, in which
case it remains paused afterwards, but it cannot be resumed. Until the snapshot is on disk, the VM
can be stopped, which also cancels the snapshot. It cannot be forked, its disks cannot be resized,
and no other snapshot can start. The same applies to a [migration](migration.md#limits). While the
guest is paused for a migration, no setting of the VM can change.

Wait for the snapshot to finish, and try again. If the snapshot is not needed, cancel the request
that started it, such as `kiln snapshot create`, with Ctrl-C: the VM resumes immediately.

## KILN-E0503

**The snapshot cannot be written**

The snapshot directory must not exist yet, and its parent directory must exist. The user of
`kiln snapshot create` or `kiln snapshot merge` needs write access there. The message says which
file is affected, and why.

If the disk is full, note that a snapshot needs up to as much space as the guest has memory. Memory
that the guest never used takes no space if the file system supports sparse files. The VM continues
as before, and no part of the snapshot is left behind. An API client must send regular, empty files
that are open for writing.

## KILN-E0504

**The VM ended before its snapshot was written**

The VM was stopped or removed, or it failed, while its snapshot was being written, or its guest shut
down or rebooted before all of its memory was copied. There is no snapshot: a partial memory image
is useless.

`kiln inspect` shows why the VM ended. Start it again, and take another snapshot.

`kiln disk merge --vm` reports this error if the VM stops or its guest reboots during the merge of
layers from temporary overlays. After a reboot, the VM still has its original layers: repeat the
command.

## KILN-E0505

**The snapshot cannot be read**

A snapshot is a directory with the files `state` and `memory`, plus `changed-pages` if it is
incremental. One of them is missing, cannot be opened, or is not the expected kind of file.

Check the path, and that the VM process has read access to all the files. In a jail, the path is
relative to the jail's root, and the files must be readable by the jail user.

A running VM ends with this error if it was restored lazily and its memory can no longer be read,
for example because the file was truncated or its disk failed. The guest never ran with incorrect
memory. Restore it again from an intact snapshot, and do not modify the files while a VM is running
from them. With `--load eager`, all memory is read before the guest runs.

## KILN-E0506

**The snapshot is damaged**

`state` is empty or does not match its checksum, or the length of `memory` does not match the guest
memory size. In an incremental snapshot, `changed-pages` may also fail its checksum. The usual
causes are an unfinished copy or a full disk.

Copy the snapshot again from its source. If the source is also damaged, it cannot be repaired. Kiln
writes `state` last, so an interrupted snapshot never looks complete.

## KILN-E0507

**This version of Kiln does not read the snapshot format**

The snapshot was written by a newer Kiln, or by a much older one. The message gives that version.
`kiln version --output json` lists the formats that your version reads.

Every release reads all snapshots of its major version and of the previous one. For a newer snapshot,
use a Kiln at least as new as the one that wrote it. For an older one, restore it and save it again
with an intermediate release. [The snapshot format](snapshot-format.md) has more on version
compatibility.

## KILN-E0508

**The memory server did not provide the memory**

The VM was restored with a memory server, a program that you supply to provide guest memory. Either
no server is listening on the socket, or it closed the connection, reported a failure, took too
long, or violated [the protocol](memory-server-protocol.md). The message says which, and includes
what the server reported.

A VM survives [a restart of its server](memory-server-protocol.md#restarts) if the server supports
version 2 of the protocol. The error then means that no server has returned in time, or that the new
server has other memory. "The memory server closed the connection" means that the server uses
version 1, or that the client opened the connection. With the Go and Rust libraries, set the
identity of the memory to select version 2.

If the guest was already running, the VM has ended, because a guest cannot continue without its
memory. It never ran with incorrect memory. Check the server's own output, and restore the VM again.
If the server only needs more time, also for a restart, raise the limit with `--memory-timeout`.

## KILN-E0509

**The changes since that snapshot are not known**

An incremental snapshot contains only the guest memory that changed since another snapshot, its
parent. Kiln knows these changes only if `memory.track_changes` is true in the VM's spec, and only
relative to one parent: the VM's last snapshot, or, if none has been taken since the restore, the
snapshot that it was restored from. The message says which one that is.

Name that snapshot as the parent, or take a full snapshot, which can be the parent of the next one.
To enable tracking for a VM that was saved without it, restore it with
`--set memory.track_changes=true`. The snapshot that it was restored from is then the first parent.

`kiln snapshot merge --since` reports this error if the last snapshot does not build on the one that
you named.

## KILN-E0510

**A parent snapshot is missing**

The snapshot is incremental: it contains only the changes since its parent, which may itself be
incremental. The message gives the `id` of the missing snapshot.

Pass the directory of every ancestor, up to a full snapshot, each with `--parent`, in any order.
`kiln snapshot inspect` prints the `id` and `parent` of a snapshot. `kiln snapshot merge` merges the
chain into one snapshot that needs no other. If any snapshot in the chain is lost, the memory is
incomplete, and only the snapshots before the lost one can be restored.

## KILN-E0511

**The VM was not created as forkable**

To fork a VM, its process must be able to create processes, threads and another virtual machine. A
VM that is never forked needs none of these, so its process is not allowed to do them. This is
decided before the guest runs, and cannot be changed afterwards.

Create the VM with `lifecycle.forkable` set to true, or snapshot it and restore it with
`--set lifecycle.forkable=true`.

## KILN-E0512

**The VM has a device that its clones cannot share**

The message names the device. A clone continues with the same memory, but it is a separate machine.
Two guests that write to one disk corrupt it.

A disk can be forked if it is read-only, or has an overlay to receive the guest's writes. Give the
disk an `overlay` or a `temporary_overlay` in the spec, and start the VM again.

## KILN-E0513

**A disk cannot be, or must be, in the snapshot**

A snapshot has a file for each disk that it includes. The client opens and sends these files. The
error says which disk is affected, and the problem is one of the following:

- **A disk with a `temporary_overlay` has no file.** The guest's writes to the disk are discarded
  with the VM, while the memory in the snapshot holds the guest's view of its file systems. Without
  the disk, the restored guest would corrupt its file system. The SDKs and `kiln snapshot create`
  send a file for each such disk.
- **A disk without an overlay has a file.** The guest writes to the disk itself, or only reads it,
  so its writes are not tracked. Copy the disk while the VM is paused, or start the VM with an
  `overlay` for it.
- **There is a file for a disk that the VM does not have.**

A migration with `--copy-overlay` reports the same code if the VM has no disk with this ID, or if the
disk has no persistent `overlay`. A `temporary_overlay` is always copied.

## KILN-E0514

**The memory that the VM used is not known**

A working set is the memory that a guest has used since it was restored. Kiln records it only for a
VM whose memory is mapped from its snapshot, and that started without a working set. The message
says which condition is not met:

- **The snapshot already had a working set** when the VM was restored. Remove the file `working-set`
  from the snapshot directory, restore a VM again, and record its working set.
- **The VM was not restored from this snapshot,** or from any snapshot. `kiln snapshot inspect`
  prints the `id` of a snapshot.
- **The memory was read in, or comes from a memory server.** Restore from the snapshot files with
  `"load": "lazy"`. If the VM was already restored that way, the snapshot is split into too many
  small parts: take a full snapshot. A recorded working set is also valid for restores from a memory
  server.
- **The guest has rebooted or stopped.** Restore the VM again.
- **The host cannot track memory use.** This requires Linux 6.7, and `/proc` for the VM process.
  `kiln jail` mounts a `/proc` for this purpose, unless the root directory is read-only and has no
  directory `proc`.

## KILN-E0515

**A VM cannot be restored directly from this snapshot stream**

Kiln can restore a VM from a pipe, a socket or a file that contains a snapshot stream. The snapshot
is valid, but at least one of these conditions is not met:

- **The snapshot is full.** An incremental snapshot needs the directories of its parents.
- **Every disk in the snapshot has a `temporary_overlay`.** A disk with an `overlay` remains after
  the VM has ended, and then still needs its content from the snapshot.
- **The memory is not requested from a memory server.** It is in the stream.

Store the stream as a directory, and restore from that:

```
kiln snapshot receive web.snapshot < stream
kiln snapshot restore web.snapshot
```

## KILN-E0516

**A vhost-user back end or a PCI device hides what the operation needs**

The VM has a [vhost-user device](vhost-user.md) or a [PCI device of the host](pci-passthrough.md).
Such a device can have state of its own, and writes to the guest memory without notice to Kiln. Some
operations are therefore refused:

- **A snapshot, a fork or a migration of a VM with a PCI device of the host.** Remove the device
  first with `kiln device rm`, if the VM has `lifecycle.hotplug`.
- **A snapshot of a VM with a vhost-user device whose back end cannot save its state,** such as the
  open files of a file system. The back end needs the feature `VHOST_USER_PROTOCOL_F_DEVICE_STATE`.
  Devices of the types `block`, `network` and `entropy` have no such state. Share a directory with
  [`shares`](shared-directories.md) instead of a vhost-user device of the type `file-system`: Kiln
  then saves the open files.
- **Reclaiming free memory** (`kiln reclaim`), if the back end of a vhost-user device has no [write
  log](vhost-user.md#write-log). Kiln could discard memory that the back end has just written. The
  balloon itself works.

## KILN-E0517

**The image of a pmem device can no longer be read**

The guest or a device accessed a part of a [pmem device](pmem.md) that the host can no longer
provide. Another process has truncated the image, or its storage has failed. Kiln ends the VM, so
that no wrong data leaves it.

Restore the image, and start the VM again. Do not truncate or overwrite an image while a VM uses it.
`cp` to an existing file truncates it first: copy to a new file, and rename that file.

On x86-64, KVM usually retries the access instead of reporting it, and the guest hangs. Kiln
therefore checks the size of the image every 5 s, except on network file systems and FUSE. If a read
error of the storage causes the hang, or the file system is one of these, the VM continues to run
without this error.

## KILN-E0518

**The connection between the hosts of a migration ended early**

The migration has failed, and the VM continues to run on its host. One of these is the reason:

- the network connection was lost;
- the Kiln process of the destination has ended;
- a program between the hosts has changed the data.

If the process on the destination has ended, start a new one with `kiln serve --detach`. Then repeat
the migration.

## KILN-E0519

**The other side of a migration does not support this kind of migration**

The source uses a newer protocol than the destination, or the program at the other end of the
connection is not Kiln. The code also applies to a VM with a device that cannot be migrated: a [PCI
device of the host](pci-passthrough.md), or a [vhost-user device](vhost-user.md) whose back end has
no [write log](vhost-user.md#write-log). The message names the reason. The VM continues to run on
its host.

Compare the versions of Kiln on both hosts with `kiln version`. Update the destination first, and
then the source: each version receives VMs from older versions.

## KILN-E0520

**The destination of a migration cannot run the VM**

The destination has checked the VM, and has found a reason why it cannot run there. The error
contains the reason and its own error code. `kiln explain` describes that code as well. The VM
continues to run on its host.

A common reason is a disk image that does not exist at the same path on the destination. Both hosts
need access to the disk images of the VM, for example over NFS. The overlay of a disk can be
[copied](migration.md#copied-overlays) instead, but its image must exist on both hosts. If the
destination is Kiln 1.0, it refuses copied overlays as features of a later version.

## KILN-E0521

**The guest writes too much memory for a migration with a short pause**

Kiln copies the memory, and the overlays in `--copy-overlay`, while the guest runs. It then pauses
the guest for the data that was written meanwhile. The guest writes so fast that this pause would
exceed the limit of the migration, or the storage of the destination needs too long to make the
overlays durable. The VM continues to run on its host.

Allow a longer pause, reduce the load in the guest, or use a faster network or faster storage.

## KILN-E0522

**The connection ended during the handover of a VM**

The source has released the VM to the destination, but the connection ended before the destination
reported that the guest runs. The guest may run there. The VM on this host is therefore paused, so
that the guest never runs twice. Its devices are at rest, so requests in their queues do not reach
the disks. Until it resumes, the VM cannot be saved, forked or migrated.

`kiln migrate` also reports this code if the process of the VM on this host ended during the
migration.

`kiln migrate` and the SDKs also report this code if the process of the VM does not respond to the
cancellation of a migration. The VM can then be in any state on this host: check it with
`kiln inspect` here as well.

Check the VM on the destination, for example with `kiln ps` on that host, or with `kiln inspect` and
the URL of the destination:

- **It runs there:** remove the VM on this host with `kiln rm`. This writes nothing to its disks.
- **The process there still waits for the VM,** which `kiln ps` shows as `waiting`: it may be about
  to start the guest. End it with `kiln rm` on that host, and then continue as in the next case.
- **It does not exist there:** continue the VM on this host with `kiln resume`, or with `kiln start`
  if its process has ended.
- **It is stopped there:** its process has ended since. The guest may have run there and changed the
  disks. Start the VM there, and remove it on this host.

If the migration has copied overlays, no file lock prevents that the VM runs on both hosts. Each side
would then change its own copy of the disk. Resume the VM here only after you have checked the
destination.

## KILN-E0701

**The request cannot be understood**

The API speaks HTTP/1.1. This request is not valid HTTP/1.1, or uses a feature that the API does not
support:

- a body requires a `Content-Length`, and cannot use chunked encoding;
- no path accepts a query string, the part after `?`.

The error says which applies. With `curl`, use `--data-binary`, not `--upload-file -`.

## KILN-E0702

**The API has nothing at this path**

Every path begins with `/v1`, and none ends with a slash. This path may be mistyped, or may belong
to a newer Kiln.

`GET /v1/openapi.json` describes the paths that this version of Kiln has.

## KILN-E0703

**The path does not support this method**

The path exists, but not with this method. For example, pausing a VM is a `POST`, not a `PUT`.

The `Allow` header of the response lists the methods that the path accepts, and
`GET /v1/openapi.json` describes what each one does.

## KILN-E0704

**The request is too large**

The request line and headers are limited to 16 KiB in total, and the body to 1 MiB. A spec needs far
less.

For large objects, such as disks and kernels, send their paths, not their contents.

## KILN-E0705

**The path does not serve plain HTTP**

Some paths turn their connection into a byte stream. The connection then no longer carries HTTP, so
the client must request the upgrade with the header `Connection: Upgrade` and one of these:

- `Upgrade: kiln-console` for `GET /v1/vms/{vm}/console`;
- `Upgrade: kiln-vsock` for `GET /v1/vms/{vm}/vsock`;
- `Upgrade: kiln-debugger` for `GET /v1/vms/{vm}/debugger`;
- `Upgrade: kiln-migration` for `POST /v1/migrations`.

After the response with status 101, read and write the connection directly. The commands and the
SDKs do this for you.

## KILN-E0801

**Only root can create a jail**

To confine a process, `kiln jail` changes the process's view of the host and the user that it runs
as. Linux allows only root to do this. The VM itself does not run as root, but as the user given by
`--user`.

Run the command as root, for example with `sudo`. If the host does not need this protection, for
example on your own computer, `kiln serve` does the same without a jail.

## KILN-E0802

**The directory cannot be used as a jail root**

The error says which step the host refused, and why. The `--root` directory must exist, and Kiln
must be able to add whatever is missing: `/dev/kvm` and the other devices, and the directory of the
API socket.

Create the directory first, and check that its file system is mounted. If Kiln cannot write to it,
add these yourself: the device nodes, with `mknod`, and the socket directory, all owned by the jail
user.

## KILN-E0803

**The control group cannot be used**

`--cgroup` is a cgroup v2 path below `/sys/fs/cgroup`, such as `kiln/web`, and `--cgroup-limit` is a
file in that group and its value, such as `memory.max=1G`. The error names the file that the host
refused.

- If the file does not exist, the host does not have the controller.
  `/sys/fs/cgroup/cgroup.controllers` lists the available controllers.
- If a file of an ancestor group is busy, that group contains processes. Linux then does not allow
  its child groups to have limits: choose a path below a group with no processes.
- If the value is invalid, check it against the kernel's `cgroup-v2` documentation.

## KILN-E0804

**The process cannot enter a namespace**

A jail has its own network namespace: the one given by `--network-namespace`, or otherwise an empty
one. The error says which namespace is affected.

Check that the file exists, for example with `ip netns list`, which shows the namespaces in
`/run/netns`. In a container, Kiln needs the capability `CAP_SYS_ADMIN` to create namespaces.

## KILN-E0805

**The process cannot drop its privileges**

Before creating a VM, the process restricts itself, switches to the `--user` user, and re-executes
Kiln. The error says which step the host refused. Kiln never continues with privileges that it
should not have.

The usual cause is a container or service that lacks a capability: a jail needs `CAP_SETUID`,
`CAP_SETGID`, `CAP_SETPCAP`, `CAP_CHOWN`, `CAP_MKNOD` and `CAP_SYS_ADMIN`. Another cause is a
requested limit higher than the caller's own.

## KILN-E0901

**The guest did something that its vCPU cannot execute**

A vCPU stopped in a state from which it cannot continue. The usual cause is a kernel that jumped to
an address with no code, or that was built for CPU features that the vCPU does not have.

Check the end of the guest output with `kiln logs`. For a Linux guest, boot with
`earlyprintk=ttyS0` to get more output. If the same kernel runs on another VMM or on hardware,
report it as a bug in Kiln.

If the error says that the processor cannot enter the guest, the processor or the hypervisor of the
host has refused the state of the vCPU. On x86-64, `kiln logs --kiln` prints this state, and the
kernel log of the host can contain more details. If the host is itself a VM and the guest starts
again without this error, the hypervisor below the host is a possible cause. Otherwise, report it as
a bug in Kiln, with this output.

## KILN-E0902

**The guest crashed with a processor shutdown**

A processor shuts down when it hits a fault that it cannot even begin to handle. Physical hardware
would reset. Linux does this only very early in boot, or when told to reboot this way with
`reboot=t`.

The usual causes are a kernel that is damaged or built for another machine, and an initramfs or
command line that the kernel cannot handle. For a Linux guest, boot with `earlyprintk=ttyS0` to see
how far it gets.

## KILN-E0903

**A device does not quiesce**

Before a VM can be saved, forked or rebooted, its devices must complete the guest's outstanding
requests. One device did not do so within five seconds. The message names the device by its ID in
the spec, and by its PCI slot. In the guest, `lspci` lists the devices by their slots in hexadecimal
digits: slot 10 is `00:0a.0`. Devices without an ID, such as the balloon, have only the slot.

No snapshot or clone is created, and the VM continues to run. The guest was suspended for those five
seconds. The exception is a guest that was about to reboot: it cannot continue, and its VM has
ended.

The most common cause is a disk whose storage does not respond, such as a file on an unreachable
network file system, or storage with much data to write when the guest requests a flush. Check
`dmesg` for storage errors, and try again once the storage responds.

If the message names vhost-net, the kernel of the host refused to stop serving this network card, and
may still write to the memory of the guest. The card does not work until the guest reboots or resets
it. If a reboot fails too, start the VM again in a new process.

## KILN-E0904

**The guest agent does not respond**

`kiln exec`, `kiln cp`, `kiln forward` and `kiln attach` need `kiln-agent`, a program that runs in
the guest and listens on vsock port 1023. Nothing else in Kiln needs it.

- If the message says that no program is listening on the port, the guest is running but has not
  started the agent. Configure the guest to start it like any other service. A guest that is still
  booting may need more time: see `--wait`.
- If the guest did not respond in time, it may lack a vsock driver. In Linux this is
  `CONFIG_VIRTIO_VSOCKETS`.
- A VM without a vsock device cannot be reached this way at all. Create it with `--vsock cid=3`.
- If the connection closed early, the agent or the guest has just stopped, or the VM was restored.
  `kiln logs` may have more information.

## KILN-E0905

**The guest agent cannot carry out the request**

The agent is running and understood the request, but the program, file, directory or user does not
exist in the guest, or the guest denies the operation. The message includes the reason as reported
by the guest. For a TCP port, the reason can also be that no program in the guest listens on its
loopback address.

`kiln attach` needs the program of a [container image](oci-images.md), which other VMs do not have.
`kiln console` attaches to the console of any VM. The program accepts one client at a time:
detach the other one, or follow the output with `kiln logs --follow`.

Commands are not run through a shell. For pipes, variables or `*`, invoke a shell explicitly:
`kiln exec web -- sh -c 'ls /srv | wc -l'`.

## KILN-E0906

**The files could not be copied**

`kiln cp` could not read or write a file on the host, and the message says which file and why. The
copy may be partially complete.

`kiln kernel decompress` reports this error if it cannot write the decompressed kernel, for example
because the file already exists. It leaves no incomplete file.

If the message says that a name is not a valid file name, the guest sent a name that escapes the
destination directory of the copy. Kiln rejects it. No Kiln agent sends such names, so do not trust
that guest.

## KILN-E0907

**The guest kernel panicked**

The kernel of the guest encountered an error from which it cannot recover, and then reset the
machine or turned it off. With `lifecycle.on_panic = "stop"`, Kiln stopped the VM at the panic. The
end of the guest output gives the cause, in the line that starts with `Kernel panic - not syncing`.
`kiln logs` prints the output of a background VM.

Frequent causes:

- `Unable to mount root fs`: the root disk is missing, or the kernel has no driver for its file
  system.
- `No working init found`: the root file system lacks the program that `init=` names, or cannot
  execute it.
- `Attempted to kill init!`: the init program exited. A VM that runs a single command must end with
  `poweroff -f`, `reboot -f` or their equivalent.
- `Out of memory`: the guest needs more memory.

Kiln learns of a panic only if the guest kernel has a driver for the pvpanic device. In Linux this
is `CONFIG_PVPANIC_MMIO`. Without the driver, a panic followed by a reset counts as a reboot.

## KILN-E0908

**The guest has not released a device**

A client requested the removal of a device, and the guest did not release it within the time limit.
The usual causes are a guest that is busy or still booting, and a guest kernel without the driver for
ACPI hotplug (`CONFIG_HOTPLUG_PCI_ACPI`). The request stays in effect: the device disappears as soon
as the guest releases it.

Repeat the command to notify the guest again, or set a longer `--timeout`. A reboot of the guest and
a stop of the VM complete the removal too.

## KILN-E0909

**The guest agent is too old for the request**

The guest has an older agent, which does not know the request. For example, it can run commands and
copy files, but not connect to the servers in the guest for `kiln forward`.

Replace the program `kiln-agent` in the image of the guest with the one of your release of Kiln, and
restart the guest. `kiln cp` can also replace the program in a running guest: copy the new program
next to the old one, rename it with `kiln exec`, and restart the agent. A restored or forked VM
continues to run the agent from its snapshot.

In a VM from a [container image](oci-images.md), the agent is the init process, and cannot be
replaced. Create the VM again with your release of Kiln.

## KILN-E0910

**The guest sent more data than permitted**

`kiln cp --max-size` limits what a guest can write to the file system of the host. The size includes
the content of all files, and 4 KiB for each file, directory and link in a copied directory. The
guest sent more, so the copy stopped. The files that were already copied remain, and the last one
may be incomplete.

If the size is legitimate, repeat the command with a higher limit. `kiln exec web -- du -sh
/srv/out` shows the size of the source, but an untrusted guest can report any size.

## KILN-E0911

**Program of a container image not started**

The program of the image did not start, or its guest failed while it was running. The message
contains the reason:

- **The program does not exist, or is not executable.** Kiln looks it up in `PATH`, like a shell.
  Many small images contain no shell. `kiln run IMAGE COMMAND` replaces the command of the image,
  but not its entrypoint. `--entrypoint` replaces both.
- **The user or the group does not exist** in `/etc/passwd` or `/etc/group` of the image. Use
  numbers, such as `--user 1000:1000`.
- **The kernel lacks a driver.** `--kernel` has selected a kernel without an option that VMs from
  images [need](oci-images.md#kernel).
- **The kernel panicked.** The message ends with the last lines of its console. A guest with very
  little memory can also fail in this way. The default is 512 MiB.

## KILN-E1001

**Kiln cannot listen on an address**

`kiln expose` accepts connections on the address and port given by `--listen`, and `kiln forward` on
a port of the loopback address. The host did not allow it, and the message gives the reason. Another
process may be listening there, which `ss --listening --tcp --processes` shows. The address may not
belong to this host, whose addresses `ip address` lists. Only root can use ports below 1024.

Choose another port, such as `8080:80` for `kiln forward`, or an address of this host. If
`kiln expose` listens on `0.0.0.0`, clients can connect to any of the host's addresses.

## KILN-E1002

**A certificate or key cannot be used**

`kiln expose` needs three PEM files: a certificate for this host, the private key for that
certificate, and the certificate of the authority that signs client certificates. The message says
which file could not be used, and why. Common causes are two swapped files, or a key that belongs to
another certificate.

`openssl x509 -in <file> -noout -text` prints the contents of a certificate.
[Remote access](remote-access.md) has the commands to create all the files.

A command for a remote VM reads `client.pem`, `client.key` and `authority.pem` from the directory in
`KILN_CREDENTIALS`, or from `~/.config/kiln/credentials`. If this directory contains a file
`HOST/token` for the host in the URL, the command uses this access token instead of the certificate.
The code also covers a token that cannot be read or that contains invalid characters.

## KILN-E1003

**The host of a remote VM cannot be reached**

There is no TLS connection to the address of a remote VM. The message gives the reason:

- `Connection refused`: `kiln expose` does not run there. It exits when the process of its VM exits.
- `timed out` or `No route to host`: a firewall or the network blocks the connection.
- `invalid peer certificate`: the certificate of the host is not signed by the authority in
  `authority.pem`, has expired, or is not valid for the name or IP address in the URL.

`openssl s_client -connect <address>:<port>` shows the certificate of the host.

## KILN-E1004

**The operation works only on the host of the VM**

`kiln expose` forwards the API of a VM, but TCP cannot carry open files, and other files and sockets
of the host are not part of the API. Therefore these commands do not work with a remote VM:

- `fork`, `device add`, `disk merge --vm` and `snapshot record`, which send open files;
- `logs`, which reads files in the runtime directory of the host;
- `migrate` with a remote VM as the source. The destination can be remote.

Run the command on the host of the VM, for example with `ssh`.

## KILN-E1005

**Access to a remote VM denied**

The server at the URL has answered with the HTTP status 401, because it does not accept the access
token or the certificate of the client. The token may have expired, or belong to another gateway.
`kiln expose` never sends this status.

Request a new token from the operator of the gateway. Commands read it from the file `HOST/token` in
the directory of the [credentials](#kiln-e1002). A program passes the new token to a new client of
its SDK. See [access tokens](remote-access.md#access-tokens).

## KILN-E1101

**No such container image**

The message says where Kiln has looked:

- **The store has no such image.** `kiln image list` shows all images of the current user.
- **The registry has no such image.** Compare the name and the tag with the page of the image. Kiln
  asks the registry in the name, or Docker Hub if the name has none. As in Docker, `alpine` is short
  for `docker.io/library/alpine:latest`, so `alpine:3` is another name.

A digest can be shortened to its first digits, if they match only one image.

Each user has a store. With `sudo`, Kiln uses `/var/lib/kiln/images` instead of
`~/.local/share/kiln/images`, unless `KILN_IMAGES` selects a directory.

## KILN-E1102

**Container image invalid or not supported**

Kiln cannot read the image, or cannot convert it to a disk. The message contains the reason:

- **The file is not an image.** `kiln image import` reads archives of `docker save`, and archives
  and directories with an OCI layout. The output of `docker export` is not an image, because it
  lacks the configuration.
- **The source contains several images.** Select one of them with `--select`.
- **The content does not match its digest.** The file is damaged. Create or copy it again.
- **The conversion was stopped,** because it exceeded a limit for CPU time or memory, or because it
  used a system call that it does not need. `SIGSYS` in the message means the latter. Such an image
  may be an attack. If you trust the image, report a bug.

## KILN-E1103

**Store for container images not usable**

Kiln cannot read or write the directory with the converted images. The usual cause is a full disk:
an image needs about as much storage as its files without compression. A failed import leaves no
files.

If `names.json` in this directory is damaged, remove this file. The images remain, and `kiln image
list` shows their digests. `kiln image pull` restores a name, and downloads no layers that the store
already contains.

Remove images that you no longer need with `kiln image remove`, or select a directory on another
disk with the environment variable `KILN_IMAGES`. The filesystem of the directory must support file
locks.

## KILN-E1104

**Container image in use**

A VM uses the disk of the image, so `kiln image remove` does not remove it. This also applies to a
stopped VM, which could not start again. Remove the VM first:

```
kiln ps
kiln rm web
kiln image remove alpine
```

## KILN-E1105

**Kernel or guest agent for container images not installed**

An image contains neither a kernel nor an init process for a VM. Kiln uses the files `vmlinux` and
`kiln-agent` of its release. It looks for them in the directory of the program `kiln`, and relative
to that in `../lib/kiln` and `../share/kiln`.

Unpack the complete archive of the release, and do not copy the program `kiln` alone. `KILN_KERNEL`
and `KILN_AGENT` select other files, and `--kernel` selects another kernel for one VM.

## KILN-E1106

**Container image for another architecture**

The image contains no programs for the processor of this host. The message lists the platforms that
it supports. A guest has the architecture of its host, and Kiln does not emulate another one.

Choose another tag or another image. An archive of `docker save` often contains only the platform
for which Docker has pulled the image. Kiln itself pulls the right one: `kiln image pull NAME`.

## KILN-E1107

**Wrong content from a registry**

The digest of a part of the image differs from the digest that the name or the manifest specifies.
Kiln has discarded the content. The transfer was damaged, a proxy has changed it, or somebody has
manipulated the image.

Try again. If the error remains, pull the image over another network, and report the problem to the
operator of the registry.

## KILN-E1108

**Access to the container image denied**

The registry requires other credentials for this image. Many registries, including Docker Hub, also
respond like this if the image does not exist. Therefore check the name first.

Kiln uses the first credentials for the image in these files, including those of credential helpers:

1. **Docker:** `~/.docker/config.json`. `DOCKER_CONFIG` selects another directory.
2. **Podman, Buildah and Skopeo:** `$XDG_RUNTIME_DIR/containers/auth.json`, and then
   `~/.config/containers/auth.json`. `REGISTRY_AUTH_FILE` selects another file.

With `sudo`, Kiln reads the configuration of root.

```
docker login ghcr.io
kiln image pull ghcr.io/example/app:1
```

Without Docker and Podman, write the file yourself. The value is the user name and the password or
token, separated by a colon, in Base64:

```json
{"auths": {"ghcr.io": {"auth": "dXNlcjp0b2tlbg=="}}}
```

If the message says that Kiln has no credentials, the file or its helper cannot be used. The program
of a helper, such as `docker-credential-ecr-login`, must be in a directory of `PATH`.

## KILN-E1109

**Limit of the registry reached**

The registry counts the images that a user or an address pulls, and refuses more for some time.
Docker Hub allows fewer pulls without an account than with one, and counts everyone behind the same
address.

Wait, or use an account: `docker login`. Kiln pulls an image only once, and all VMs share it.

## KILN-E1110

**Registry not reachable**

Kiln has no connection to the registry, or to the server to which the registry has redirected a
download. The message contains the reason:

- **The name of the host cannot be resolved.** Check the name of the image, and the DNS server of
  the host. A name with a period or a colon before the first slash begins with a registry:
  `example.com/app`.
- **The connection was refused, or the server does not respond.** Check the port and the firewall.
  A network without direct access to the internet needs a [proxy](oci-images.md#registries).
- **The proxy refuses the connection, or requires a user name and a password.** The message starts
  with the address of the proxy from `HTTPS_PROXY`. `NO_PROXY` lists servers that Kiln has to reach
  directly.
- **The server does not use TLS.** Only registries on this host, such as `localhost:5000`, are used
  without TLS. For another one, use `kiln image pull --plain-http`. Everyone on the network can then
  change the image, unless the name contains its digest.
- **The host does not trust the certificate.** Add the authority of the registry to the certificates
  of the host, for example with `update-ca-certificates`. `SSL_CERT_FILE` selects a file with
  authorities. For one registry, `/etc/docker/certs.d/REGISTRY/ca.crt` is sufficient.
- **The host has no list of certificate authorities.** Install the package `ca-certificates`.

An interrupted download continues by itself. This error then means that five attempts in a row have
failed.

## KILN-E1111

**Unexpected response from a registry**

The server has reported an error, or does not follow the protocol of registries. The message
contains the status and the text of the server. A status from 500 to 599 is a problem of the server,
so try again later. Otherwise, check that the host in the name of the image is a registry.

Kiln also refuses a redirection from a server with TLS to one without.

## KILN-E9901

**Bug in Kiln**

Something happened that the authors of Kiln considered impossible. It is not your fault, and other
VMs are not affected.

Please report it at <https://github.com/konradasb/kiln/issues>, with the error and the output of
`kiln --version` and `uname -a`.
