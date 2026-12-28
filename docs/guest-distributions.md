# Guest distributions

Kiln boots the kernels of common Linux distributions without changes. This includes the [compressed
kernels for aarch64](#decompression-of-a-kernel). A guest needs three files from its distribution:
the kernel, the initramfs, and a disk image with the root file system. To boot a complete cloud
image with its own boot loader, use [UEFI firmware](firmware.md#tested-images) instead.

```sh
kiln run --kernel vmlinuz --initramfs initrd.img --disk rootfs.ext4 \
  --extra-arguments 'root=/dev/vda rw' --net --vsock cid=3
```

- **The initramfs is required.** The kernel of a distribution loads the drivers for disks and
  network cards from it.
- **`root=`** names the root file system. Kiln adds this argument only for guests without an
  initramfs.
- **The network** needs a DHCP client in the guest
  ([networks](networks.md#the-address-of-the-guest)).
- **The guest agent** is a [package](guest-agent.md#guest-installation) or a single program.

## Tested distributions

| Distribution | Kernel on x86-64 | Kernel on aarch64 |
|---|---|---|
| Debian 13 | 6.12.122 | 6.12.122 |
| Ubuntu 24.04 | 6.8.0-163 | 6.8.0-163 |
| Ubuntu 26.04 | 7.0.0-56 | 7.0.0-56 |
| Fedora 44 | 7.3.11-200 | 7.3.11-200 |
| Rocky Linux 9.9 | 5.14.0-741 | 5.14.0-741 |
| Rocky Linux 10 | 6.12.0-264 | 6.12.0-264 |
| Amazon Linux 2023 | 6.12.120 | 6.12.120 |
| Alpine Linux 3.25 | 7.3.11-0-virt | 7.3.11-0-virt |
| openSUSE Leap 16.1 | 6.12.0-160100.10 | 6.12.0-160100.10 |
| Arch Linux | 7.3.11-arch1-2 | no official image |

The following features work in each of them:

- a boot in which all services start
- the network, with an address from DHCP
- commands through the guest agent
- hotplug and removal of vCPUs, memory and disks, with two exceptions on aarch64:
  - no hotplug of vCPUs with Ubuntu 24.04 and Rocky Linux 9.9, whose kernels are too old. With
    Amazon Linux 2023, a program in the guest has to bring an additional vCPU online itself, and the
    guest cannot release a vCPU ([hotplug](hotplug.md#vcpus))
  - no hotplug of memory with Amazon Linux 2023, whose kernel has no driver for it
- shared directories
- forks, snapshots and restores, with the correct time after a restore
- reboot and shutdown on request

The tests ran from 26 to 28 December 2026:

- on x86-64, on a host with an Intel Pentium J5040 and Linux 6.12.122. Rocky Linux 10 requires a CPU
  of the level x86-64-v3, so it was tested on an Intel Xeon Platinum 8488C (AWS `m7i.metal-24xl`)
- on aarch64, in a Linux VM on an Apple M4, so the guests were nested. These tests have not run on
  any other aarch64 host

## Requirements of the features

| Feature | Requirement in the guest |
|---|---|
| Hotplug of vCPUs on aarch64 | Linux 6.11 or later with `CONFIG_ACPI_HOTPLUG_CPU` ([hotplug](hotplug.md#vcpus)) |
| Hotplug of memory | `CONFIG_VIRTIO_MEM` |
| `kiln stop`, on systems with systemd | `dbus`, which `systemd-logind` needs to react to the power button |
| `kiln stop`, on Alpine Linux | the service `acpid` |
| Shared directories on Amazon Linux 2023 | the package `kernel6.12-modules-extra`, or that of another kernel version |
| Initramfs of Fedora, Rocky Linux and Amazon Linux | `hostonly="no"` in `/etc/dracut.conf`, if the initramfs is created on another machine |
| Initramfs of openSUSE, if created on another machine | `hostonly="no"` in a file such as `/etc/dracut.conf.d/90-generic.conf`. The configuration of the distribution overrides `/etc/dracut.conf` |
| Initramfs of Arch Linux, if created on another machine | `mkinitcpio` without the hook `autodetect` |

To run a single program, start a [container image](oci-images.md) directly. This section is about guests
with an init system. Container images of a distribution contain neither a kernel nor an init system. The [Dockerfile of
the tests](../guest/distributions/Dockerfile) lists the packages that each distribution needs. The
[cookbook](cookbook.md#build-a-guest-image) describes how to create the disk.

## Decompression of a kernel

Most distributions compress their kernels for aarch64. Kiln decompresses them at each start and at
each reboot, before the guest starts. Decompress the kernel once if the boot time matters. Kiln
then starts the guest while it still loads the kernel.

| Kernel | Format | Time |
|---|---|---:|
| Alpine Linux 3.25 | EFI zboot with gzip | 60 ms (60 to 76) |
| Ubuntu 24.04 | gzip | 105 ms (105 to 109) |
| Fedora 44 | EFI zboot with Zstandard | 174 ms (171 to 180) |
| Ubuntu 26.04 | EFI zboot with Zstandard, in another EFI program | 175 ms (172 to 180) |

The times are medians of 11 runs with their ranges, on an Apple M4 with other programs running. They
cover only the decompression, with the file in the page cache, and not the boot.

The command works on any host, also on a Mac, and with every kernel in this table:

```sh
kiln kernel decompress vmlinuz Image
```

- **The new file must not exist.** The command never replaces a file, and a failure leaves none.
- **A kernel that is not compressed is copied**, such as that of Debian 13. A script can therefore
  treat all distributions alike.
- **Any other file is an error** with the code [`KILN-E0409`](errors.md#kiln-e0409).

The command writes only the kernel of a [unified kernel image](#unified-kernel-images).

On x86-64, a `bzImage` decompresses itself in the guest.

## Unified kernel images

A unified kernel image (UKI) contains a kernel, an initramfs and a kernel command line. Kiln boots
such a file directly on x86-64 and aarch64, without firmware:

```sh
kiln run --kernel linux.efi --disk root.img
```

- **`--initramfs` replaces the initramfs in the file.**
- **The command line in the file follows the [defaults of
  Kiln](INTERFACE.md#kernel-arguments),** and can override them. Linux uses the last value of most arguments.
- **`--extra-arguments` are added after both.** If the file selects another console, add
  `--extra-arguments console=ttyS0`.
- **`--arguments` replaces the defaults and the command line in the file.**
- **A VM from a [container image](oci-images.md#kernel)** uses only the kernel of the file.

If the file has several profiles, Kiln uses the first one. It does not verify signatures, and
ignores microcode and device trees. To select a profile, start the image from a disk with [UEFI
firmware](firmware.md), which requires x86-64.

## Running the tests

```sh
cargo xtask distributions               # all distributions
cargo xtask distributions fedora-44     # one of them
```

The task needs Docker, and root on a Linux host with KVM, or a Mac with an M3 or later. It builds
each distribution from its current packages, so a later run can test a newer kernel. On aarch64, it
omits Arch Linux, which has no official image for this architecture. The [README of
xtask](../crates/xtask/README.md) describes the hosts on which it can run.
