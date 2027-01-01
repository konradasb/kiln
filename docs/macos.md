# VMs on a Mac

Kiln runs aarch64 Linux guests on a Mac with Apple silicon, through Hypervisor.framework. The
commands, the spec and the API are the same as on Linux, but [some features](#missing-features) are
missing. A Mac is suitable for development and tests with your own guests. For a service, use Linux.

## Requirements

- A Mac with Apple silicon.
- macOS 26 or later. On an older version, `kiln` can only manage [VMs on other
  hosts](remote-access.md#commands).
- A version of Kiln after 1.0.1, which is only a client on macOS. Until the next release, [build
  Kiln from source](#build-from-source).
- For networks, [gvproxy](https://github.com/containers/gvisor-tap-vsock) 0.9.0 or later in `PATH`:
  see [Networks](#networks).

`kiln doctor` checks the Mac, gvproxy and the files for [container images](#container-images).
Neither root nor an extension of the system is necessary.

## First VM

Download Kiln, and start a VM from a container image:

```console
$ releases=https://github.com/konradasb/kiln/releases/latest/download
$ curl -fsSL $releases/kiln-macos-aarch64.tar.gz | tar -xz
$ export PATH="$PWD/kiln:$PATH"
$ kiln doctor
ok       hypervisor   Hypervisor.framework can create a VM
ok       gvproxy      installed, for the networks of guests
ok       containers   the kernel and the guest agent for container images are installed
$ kiln run alpine echo hello
hello
```

A VM can also have its own kernel and root file system. Those of the quick start are in another
archive. The following commands start such a VM in the background, and run a command in it:

```console
$ curl -fsSL $releases/kiln-guest-aarch64.tar.gz | tar -xz
$ kiln run --detach --name one --kernel guest/vmlinux --vsock cid=3 \
    --disk path=guest/rootfs.ext4,overlay=one.overlay
$ kiln exec one -- uname -sm
Linux aarch64
$ kiln rm --force one
```

Without `--detach`, the console of this guest is attached to your terminal, and `Ctrl-]` ends the VM.

A browser marks downloaded files as quarantined, and macOS then refuses to run the program, because
Apple has not notarised it. `curl` and Homebrew do not mark files. To remove the mark, run `xattr -d
com.apple.quarantine kiln/kiln`.

## Container images

[`kiln run IMAGE`](oci-images.md) and `kiln image` work as on Linux. The archive for macOS and the
Homebrew formula contain the kernel and the guest agent for these VMs. The following differs on a
Mac:

- **The image needs a variant for arm64.** Most images on Docker Hub have one.
- **A network needs `--net backend=user`, or published ports,** as in `kiln run --net ports=8080:80
  nginx`. `--net` without a value requires Linux.
- **Certificate authorities in the keychain are not used.** Kiln trusts those of
  `/etc/ssl/cert.pem`. For a registry or a proxy with a certificate of your company, let
  `SSL_CERT_FILE` name a PEM file with all necessary authorities.

`kiln run alpine true` takes 0.08 s if the image is stored ([conditions of the
measurement](decisions/0266-container-images-on-macos.md)).

## Networks

A guest reaches the internet over a [userspace network](networks.md#userspace-networking), which
gvproxy provides. Download it, compare its checksum, and install it in a directory of `PATH`, such
as `~/.local/bin`:

```console
$ releases=https://github.com/containers/gvisor-tap-vsock/releases/latest/download
$ curl -fsSLO $releases/gvproxy-darwin
$ curl -fsSL $releases/sha256sums | grep ' gvproxy-darwin$' | shasum -a 256 -c
gvproxy-darwin: OK
$ mkdir -p ~/.local/bin
$ install -m 755 gvproxy-darwin ~/.local/bin/gvproxy
```

Podman contains gvproxy too, but not in `PATH`. With Homebrew, it is
`$(brew --prefix podman)/libexec/podman/gvproxy`.

`--net backend=user` then gives a guest a network, and `ports` publishes its ports on the Mac:

```console
$ kiln run --net backend=user,ports=8080:80 --kernel guest/vmlinux --disk path=guest/rootfs.ext4
```

- **The addresses are the same as on Linux:** 198.18.0.2 for the guest, and 198.18.0.1 for the
  gateway and the DNS server.
- **The guest cannot reach services that listen only on 127.0.0.1 of the Mac.** It reaches those
  that listen on all addresses, at the address of the Mac in its network. `reach=internet` [prevents
  this](networks.md#guest-egress-policy) if that address is private.
- **Published ports** accept connections only from the Mac itself, unless you name another address,
  as in `ports=192.168.1.20:8080:80`. With `0.0.0.0`, a port is open on all IPv4 **and IPv6**
  addresses of the Mac, because gvproxy cannot listen on all IPv4 addresses alone. An IPv6 address
  can be reachable from the internet if neither the router nor the firewall of the Mac prevents it.
- **Throughput** is 11.0 Gbit/s from the guest to the Mac, and 14.2 Gbit/s to the guest (Apple M4,
  gvproxy 0.9.1, one TCP connection, median of 10 transfers).
- **A VM starts 0.03 s later** with a network.

Decision [0264](decisions/0264-userspace-networking-on-macos.md) explains the choice of gvproxy.

## Shared directories

`--share` gives a guest access to a directory of the Mac, as on Linux:

```console
$ kiln run --share src --kernel guest/vmlinux --disk path=guest/rootfs.ext4
```

The guest mounts it with `mount -t virtiofs share0 /mnt`. The page on [shared
directories](shared-directories.md) describes the options and the behaviour. The following differs
on a Mac:

- **Names that differ only in case are one file,** as for every program on the Mac, unless the
  volume is case-sensitive. The same applies to different Unicode forms of a name. A source tree
  with both `Makefile` and `makefile` needs a disk, or a case-sensitive volume.
- **The guest cannot create sockets and device nodes** in the directory. The upper directory of an
  overlay file system needs a disk. FIFOs work.
- **`fsync` takes about 4 ms,** because it waits for the drive. This slows down programs that
  call it often, such as databases and package managers.
- **The guest does not see the extended attributes of macOS,** such as the quarantine mark.
- **macOS can ask for permission** when Kiln opens `Desktop`, `Documents`, `Downloads` or a network
  volume.
- **Do not move the directory while the VM runs.** The guest loses its access to it.
- **A fork or a restore can disturb the listing of a directory** whose entries change at the same
  time. A program that reads it at that moment can miss entries, so `rm -r` can fail with "Directory
  not empty" and has to be repeated.

A guest reads a file from the page cache of the Mac at 7,330 MiB/s, and writes at 1,780 MiB/s with
an `fsync` at the end. It creates 6,900 small files per second ([conditions of the
measurement](decisions/0265-shared-directories-on-macos.md)).

## Snapshots

[Snapshots](snapshots.md), [crash dumps](crash-dumps.md) and restores have the same commands, API
and files as on Linux. The differences are:

- **A snapshot can continue only on the kind of host that created it.** A Mac refuses a snapshot
  from Linux with `KILN-E0501`, and the reverse. Apple does not promise that a new version of macOS
  accepts the snapshots of an older one.
- **The pause does not depend on the speed of the disk.** The guest continues while Kiln writes a
  copy-on-write copy of its memory. The pause was 10 ms for a guest that used 50 MiB, and 85 ms for
  one that used 1.6 GiB (Apple M4, medians of 20 VMs).
- **A restore takes 14 ms** for a guest with 512 MiB, or 19 ms with `--load eager`, until the
  command ends (Apple M4, medians of 25 restores).
- **[Incremental snapshots](snapshots.md#incremental-snapshots)** need `memory.track_changes = true`,
  as on Linux. After a change of 10 MiB in a guest that used 1.6 GiB, the command took 76 ms instead
  of 844 ms for a full snapshot, and the pause was 19 ms instead of 60 ms (Apple M4, medians of 10
  VMs). The first write of the guest to a page after a snapshot takes about 2 µs longer.
- **Not available:** memory servers, disk servers, and recorded [working
  sets](snapshots.md#working-sets).

A restored VM with `--net backend=user` gets a new gvproxy, and the guest keeps its addresses. While
the original VM runs, publish other ports: `--net net0=ports=8081:80`.

## Forks

[`kiln fork`](forks.md) clones a running VM whose spec has `lifecycle.forkable = true`. The commands
and the API are the same as on Linux. The first fork of a VM paused a guest with 512 MiB for 21 ms,
and one that used 1.5 GiB for 85 ms (Apple M4, medians of 20 VMs). Later forks paused the guests for
8 to 14 ms.

Decision [0267](decisions/0267-snapshots-on-macos.md) explains the design of snapshots and forks.

## Live migration

[`kiln migrate`](migration.md) moves a running VM to another process or another Mac. A Mac and a
Linux host cannot exchange VMs: the destination refuses the VM with `KILN-E0520` before any memory
is copied. The commands are the same as on Linux, except for these points:

- **Published ports.** The destination starts its own gvproxy while the VM still runs on the source.
  On the same Mac, publish other ports: `kiln migrate --net net0=ports=8081:80 web web2`.
- **Network connections end** at the destination, because they belong to the gvproxy of the source.

Between two processes of one Mac, a guest with 512 MiB and 200 MiB of random data moved in 95 ms,
and was paused for 12 ms (Apple M4, medians of 10 migrations).

## Missing features

A command or a spec that needs one of these features fails with an error that names it:

- network cards on tap devices, automatic networks (`--net` without a value), and network cards with
  several queue pairs, `vhost` or a `socket`. Use `--net backend=user`;
- [some options of snapshots](#snapshots);
- [open files of the caller](INTERFACE.md#file-descriptors-in-place-of-paths), such as `/dev/fd/5`, in
  the commands of `kiln`. Clients of the API can send open files;
- vhost-user devices, disk servers and PCI devices of the host;
- disks with direct I/O, block devices of the Mac as disks, reserved huge pages, and jails;
- [CPU profiles](cpu-profiles.md) that hide a feature of the processor or limit its physical
  addresses, and the [debugger](debugging.md) for the kernel of the guest, `kiln debug`. The
  alternative to the debugger is a [crash dump](crash-dumps.md).

[Nested virtualization](nested-virtualization.md), performance counters and UEFI firmware are missing
in all aarch64 guests, also on Linux.

Decision [0261](decisions/0261-hypervisor-independent-core.md) explains the reasons.

## Isolation

The process of a VM has a sandbox profile, which denies access to other files, programs and
networks. The processes that download and convert a container image have profiles too. gvproxy runs
outside this process, with a profile of its own that permits network connections, but no access to
other files and programs. A shared directory has a process of its own too, which can access only
this directory. The protection is weaker than that of Linux with a jail: see [VMs on
macOS](threat-model.md#vms-on-macos).

## Differences

- **The runtime directory is `~/.local/state/kiln`,** unless `XDG_RUNTIME_DIR` is set. It contains the
  [files of each VM](INTERFACE.md#files), and remains after a restart of the Mac.
- **The sleep of the Mac is a pause for its guests.** When the Mac wakes up, the clocks of a guest
  advance by at most 10 s, and the [guest agent](guest-agent.md#wall-clock-on-aarch64) then sets the
  wall clock. In a guest without the agent, the wall clock is late after a longer sleep. To set it
  from the real-time clock of the VM, run `hwclock -s -u` in the guest. Decision
  [0311](decisions/0311-guest-clocks-after-the-sleep-of-a-mac.md) explains the design.
- **A VM can have at most 64 vCPUs,** including those of `cpu.max` (Apple M4). The limit depends on
  the processor, and the error for a larger number contains it.
- **The host has pages of 16 KiB.** The balloon and [`kiln reclaim`](memory.md) return memory only
  if all four guest pages of a host page are free. In a VM restored with `--load lazy`, they cannot
  return the pages of the snapshot that the guest has changed, but the next snapshot omits them.
- **Activity Monitor can show too little memory for a VM.** After the balloon or `kiln reclaim` has
  returned memory, macOS does not count the part of it that the guest uses again.
- **An overlay needs a file system with sparse files,** such as APFS. HFS+, which older external
  drives use, reserves the space for the whole disk.
- **A blocking `read` of a Unix socket can miss the end of the data,** in about 1 of 1000 cases in
  which it begins while the other program shuts down its sending side. This is an error of macOS. A
  program that connects to the [socket of a vsock device](vsock.md) should call `poll` before each
  `read`, as the commands and the guest agent client of Kiln do.

## Build from source

`cargo run` signs the program with the entitlement that Hypervisor.framework requires. After `cargo
build`, sign it yourself:

```console
$ cargo build --release --package kiln
$ codesign --force --sign - --entitlements lab/mac-hypervisor/entitlements.plist \
    target/release/kiln
```
