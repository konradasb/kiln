#!/usr/bin/env bash
# Builds the disk, the kernel and the initramfs of a Linux VM that runs the KVM tests.
#
#   build.sh OUT
#
# This script runs in the container of the Dockerfile in this directory. OUT receives `disk.ext4`,
# `initramfs` and `kernel`.
set -euo pipefail

out=${1:?usage: build.sh OUT}

cp /host/boot/initrd.img-* "$out/initramfs"
# Virtualization.framework boots only an uncompressed kernel, which Debian provides for arm64. Kiln
# also boots the compressed one for amd64.
cp /host/boot/vmlinuz-* "$out/kernel"
rm -f "$out/disk.ext4"
# The file is sparse. The free space is for the tests, whose programs take 3 GiB on x86-64.
truncate --size 10G "$out/disk.partial"
mke2fs -q -t ext4 -L kiln-host -d /host "$out/disk.partial"
mv "$out/disk.partial" "$out/disk.ext4"
