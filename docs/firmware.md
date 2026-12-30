# UEFI firmware

With UEFI firmware, a VM boots like a PC: the firmware starts the boot loader of a disk, which
selects the kernel. A cloud image of a distribution then boots without a separate kernel, and an
updated kernel in the guest takes effect at the next reboot.

Without firmware, Kiln starts the kernel directly. This is faster, and is the better choice for VMs
that you start often ([guest distributions](guest-distributions.md)).

```sh
kiln run --firmware CLOUDHV.fd --memory 1GiB --net \
  --disk path=debian-13-nocloud-amd64.qcow2,format=qcow2,overlay=debian.overlay
```

## Cloud image

Download the firmware, and verify its checksum:

```sh
curl -fLO https://github.com/cloud-hypervisor/edk2/releases/download/ch-97eeb7b09/CLOUDHV.fd
echo 'dc2fc8f0e43b96712d9fccc52a3a590769606412b3e1bc911d217addd3bef624  CLOUDHV.fd' | sha256sum -c
```

Download a cloud image, and start it with the command above. The writes of the guest go to an
overlay, and the image stays unchanged:

```sh
curl -fLO https://cloud.debian.org/images/cloud/trixie/latest/debian-13-nocloud-amd64.qcow2
```

The same VM as a spec file:

```toml
[boot]
firmware = "CLOUDHV.fd"

[memory]
size = "1GiB"

[[disks]]
path = "debian-13-nocloud-amd64.qcow2"
format = "qcow2"
overlay = "debian.overlay"

[[networks]]
backend = "automatic"
```

This image has no password for `root`, and no `cloud-init`. Other images need a [seed
disk](#configuration-with-cloud-init) for the first login.

`boot.kernel`, `boot.initramfs`, `boot.arguments` and `boot.extra_arguments` are not allowed with
firmware. Change the kernel arguments in the configuration of the boot loader, inside the guest.

## Configuration with cloud-init

Most cloud images contain `cloud-init`, which configures the guest at its first boot. It reads the
files `user-data` and `meta-data` from a *seed disk*, a small ISO 9660 or FAT file system with the
label `cidata`. This `user-data` permits a login over SSH for the default user of the image, such as
`debian`, and installs the [guest agent](guest-agent.md) from the seed disk:

```yaml
#cloud-config
ssh_authorized_keys:
  - ssh-ed25519 AAAA… user@host
runcmd:
  - mount -o ro LABEL=cidata /mnt
  - dpkg -i /mnt/kiln-agent-x86_64.deb
  - umount /mnt
```

`meta-data` contains the identity of the VM. `cloud-init` configures the guest again if
`instance-id` changes:

```yaml
instance-id: web
local-hostname: web
```

Create the disk with `xorriso`, and add it to the VM after the image:

```sh
xorriso -as genisoimage -output seed.iso -volid cidata -joliet -rock \
  user-data meta-data kiln-agent-x86_64.deb
kiln run --detach --name web --firmware CLOUDHV.fd --memory 1GiB --net --vsock cid=3 \
  --disk path=debian-13-generic-amd64.qcow2,format=qcow2,overlay=web.overlay \
  --disk path=seed.iso,read_only=true
```

Several VMs can use one seed disk at the same time, because they only read it.

## Tested images

| Distribution | Name in the test | Image | Kernel | Result |
|---|---|---|---|---|
| Debian 13 | `debian-13` | `debian-13-generic-amd64.qcow2` | 6.12.122 | all features work |
| Ubuntu 24.04 | `ubuntu-24.04` | `ubuntu-24.04-server-cloudimg-amd64.img` | 6.8.0 | all features work |
| Ubuntu 26.04 | `ubuntu-26.04` | `ubuntu-26.04-server-cloudimg-amd64.img` | 7.0.0 | all features work |
| Fedora 44 | `fedora-44` | `Fedora-Cloud-Base-Generic-44-1.7.x86_64.qcow2` | 6.19.10 | all features work |
| Rocky Linux 9 | `rocky-9` | `Rocky-9-GenericCloud-Base.latest.x86_64.qcow2` | 5.14.0 | all features work |
| Rocky Linux 10 | `rocky-10` | `Rocky-10-GenericCloud-Base.latest.x86_64.qcow2` | | not tested, because the test host has no CPU of the level x86-64-v3 |
| Amazon Linux 2023 | `amazon-2023` | `al2023-kvm-*-kernel-6.1-x86_64.xfs.gpt.qcow2` | 6.1.193 | all features work except shared directories: the image has no driver for virtiofs |
| openSUSE Leap 16.1 | `opensuse-16.1` | `Leap-16.1-Minimal-VM.x86_64-Cloud.qcow2` | 6.12.0 | all features work |
| Arch Linux | `arch` | `Arch-Linux-x86_64-cloudimg.qcow2` | 7.3.8 | all features work |

`debian-13-nocloud-amd64.qcow2` was tested by hand on an Intel Pentium J5040 server: the network,
hotplug of vCPUs, memory and disks, a snapshot, a restore, a reboot and a shutdown work.

Rocky Linux 10 requires a CPU of the level x86-64-v3. The test omits it on other CPUs.

The test boots the current image of each distribution with `CLOUDHV.fd`. `cloud-init` installs the
guest agent from a seed disk. The test then covers the services of the distribution, the network
with DHCP, hotplug and removal of vCPUs, memory and disks, shared directories, a fork, a snapshot
with a restore, a reboot and a shutdown:

```sh
cargo xtask cloud-images              # all images
cargo xtask cloud-images fedora-44    # one of them
```

The task needs root on an x86-64 Linux host with KVM. It downloads about 6 GB to
`.lab/cloud-images`, and verifies each image with the checksum that the distribution publishes. A
later run downloads an image again only if the distribution has replaced it. The writes of the
guests go to overlays.

## Supported firmware

| Firmware | Tested version | Properties |
|---|---|---|
| `CLOUDHV.fd` of EDK2 | [`ch-97eeb7b09`](https://github.com/cloud-hypervisor/edk2/releases/tag/ch-97eeb7b09) | complete UEFI firmware, for any image. The recommended choice |
| [`rust-hypervisor-firmware`](https://github.com/cloud-hypervisor/rust-hypervisor-firmware) | 0.5.0 | small, and without UEFI variables. It cannot start images that use `shim`, such as Debian 13 |

Other builds of EDK2, such as `OVMF.fd` for QEMU, expect the hardware of a PC, and Kiln refuses them
([KILN-E0409](errors.md#kiln-e0409)). Kiln does not contain firmware. A vulnerability in the
firmware affects only the guest that runs it, but replace the file when a new version is available.

## Behaviour

- **Boot order.** The firmware starts `\EFI\BOOT\BOOTX64.EFI` from the first disk with this file,
  unless the guest has set a boot order.
- **Reboot.** The firmware file must exist as long as the guest can reboot, because each boot reads
  it again.
- **Memory hotplug needs a setting in the guest.** Kiln cannot add its [two kernel
  arguments](memory.md#memory-hotplug). Add them to the configuration of the boot loader, or create
  the file `/etc/tmpfiles.d/memory-hotplug.conf` in a guest with systemd, which has the same effect
  from the next boot:

  ```text
  w /sys/devices/system/memory/auto_online_blocks - - - - online
  w /sys/module/memory_hotplug/parameters/online_policy - - - - auto-movable
  ```

- **All other features are independent of the firmware,** including [snapshots](snapshots.md),
  [forks](forks.md) and [hotplug of vCPUs and devices](hotplug.md).

## Performance

The firmware adds this time to each boot, from the start of the VM to the first output of a small
EFI program on the disk:

| Firmware | Time |
|---|---:|
| `CLOUDHV.fd` | 395 ms (342 to 468) |
| `rust-hypervisor-firmware` | 48 ms (31 to 62) |

These are medians of 10 runs with the minimum and the maximum, on an Intel Pentium J5040 server that
also ran other programs. The guest had 2 vCPUs and 256 MiB of memory. The boot loader and the kernel
take additional time. To avoid all of it, restore a [snapshot](snapshots.md) of a booted VM.

## Limits

- **UEFI variables are lost when the VM ends.** This includes a boot order that the guest has set.
  Images that boot from the default path are not affected.
- **There is no Secure Boot.**
- **Only x86-64 guests** can use firmware.
- **PCI devices of the host with large BARs,** such as GPUs, exclude `memory.max`, pmem devices and
  `lifecycle.hotplug` ([PCI passthrough](pci-passthrough.md#limits)).
- **Windows has not been tested.** It needs `cpu.hyper_v = true`, which gives the guest the Hyper-V
  interface of KVM, and the drivers for virtio devices of the project `virtio-win`.

## Internals

| Crate | Content |
|---|---|
| [`kiln-boot`](../crates/kiln-boot/README.md) | the loader for firmware and kernels |
| [`kiln-pci`](../crates/kiln-pci/README.md) | the configuration ports and the BARs |
| [`kiln-devices`](../crates/kiln-devices/README.md) | the ACPI timer |

Decision records:

- [0201](decisions/0201-uefi-firmware.md): UEFI firmware
- [0202](decisions/0202-hyper-v-interface.md): Hyper-V interface
- [0252](decisions/0252-large-bars-with-uefi-firmware.md): large BARs with UEFI firmware
