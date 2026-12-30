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

`kiln doctor` checks the first two. Neither root nor an extension of the system is necessary.

## First VM

Download Kiln, and the kernel and the root file system of the quick start:

```console
$ releases=https://github.com/konradasb/kiln/releases/latest/download
$ curl -fsSL $releases/kiln-macos-aarch64.tar.gz | tar -xz
$ curl -fsSL $releases/kiln-guest-aarch64.tar.gz | tar -xz
$ export PATH="$PWD/kiln:$PATH"
$ kiln doctor
ok       hypervisor   Hypervisor.framework can create a VM
```

Start a VM in the background, and run a command in it:

```console
$ kiln run --detach --name one --kernel guest/vmlinux --vsock cid=3 \
    --disk path=guest/rootfs.ext4,overlay=one.overlay
$ kiln exec one -- uname -sm
Linux aarch64
$ kiln rm --force one
```

Without `--detach`, the console of the guest is attached to your terminal, and `Ctrl-]` ends the VM.

A browser marks downloaded files as quarantined, and macOS then refuses to run the program, because
Apple has not notarised it. `curl` and Homebrew do not mark files. To remove the mark, run `xattr -d
com.apple.quarantine kiln/kiln`.

## Missing features

A command or a spec that needs one of these features fails with an error that names it:

- network cards. Programs in the guest and on the host can communicate over [vsock](vsock.md), and
  `kiln forward` makes TCP servers in the guest available on the host;
- shared directories. `kiln cp` copies files;
- container images as root file systems;
- snapshots, forks, live migration and crash dumps;
- vhost-user devices, disk servers and PCI devices of the host;
- disks with direct I/O, reserved huge pages, and jails.

Decision [0261](decisions/0261-hypervisor-independent-core.md) explains the reasons.

## Isolation

The process of a VM has a sandbox profile, which denies access to other files, programs and
networks. The protection is weaker than that of Linux with a jail: see [VMs on
macOS](threat-model.md#vms-on-macos).

## Differences

- **The clock of a guest is late after the Mac has slept,** because the counter of the guest stops
  meanwhile. The [guest agent](guest-agent.md#wall-clock-on-aarch64) does not notice this, because it
  only corrects the clock after a jump of the counter. To set the clock from the real-time clock of
  the VM, run `kiln exec one -- hwclock -s -u`.
- **The host has pages of 16 KiB.** The balloon returns memory only if all four guest pages of a
  host page are free.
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
