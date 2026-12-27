#!/usr/bin/env bash
# Builds the root file system for the tests and benchmarks of Kiln. It contains
# BusyBox, iperf3 and fio from Alpine Linux, kiln-test-guest as the init process,
# and kiln-agent, which only some tests start.
#
#   ./build.sh x86_64|aarch64 INIT AGENT OUT
#
# INIT and AGENT are the static binaries of kiln-test-guest and kiln-agent. The
# directory OUT receives rootfs-ARCH.ext4, rootfs-ARCH.packages with the versions
# of all packages, and layer-ARCH.tar with the same packages as the layer of a
# container image. The script runs in the container of the Dockerfile in
# this directory. It executes no program of the guest, so it supports a machine of
# another architecture.
set -euo pipefail

usage='usage: build.sh x86_64|aarch64 INIT AGENT OUT'
architecture=${1:?$usage}
init=${2:?$usage}
agent=${3:?$usage}
out=${4:?$usage}

release=v3.25
size=64M

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/root

mkdir -p "$root/etc/apk/keys"
cp "/usr/share/apk/keys/$architecture/"* "$root/etc/apk/keys/"
printf 'https://dl-cdn.alpinelinux.org/alpine/%s/%s\n' \
  "$release" main "$release" community >"$work/repositories"

guest_apk=(apk --root "$root" --arch "$architecture" --repositories-file "$work/repositories")
"${guest_apk[@]}" --initdb --no-scripts --quiet add busybox fio iperf3 musl
"${guest_apk[@]}" list --installed | sort >"$out/rootfs-$architecture.packages"

# The scripts of apk create the links to BusyBox, and cannot run here.
mkdir -p "$root"/{dev,mnt,proc,root,run,sbin,sys,tmp}
for applet in awk cat chmod cp date dd df dmesg echo free grep head hostname ip \
  kill ln ls mkdir mount nproc ping poweroff ps reboot rm sed sh sleep sync \
  tail test touch true umount uname wc; do
  ln -sf /bin/busybox "$root/bin/$applet"
done
# A container image has no init process and no agent.
tar -cf "$work/layer.tar" -C "$root" .
mv "$work/layer.tar" "$out/layer-$architecture.tar"

install -m 755 "$init" "$root/sbin/init"
ln -sf /sbin/init "$root/bin/kiln-test-guest"
install -m 755 "$agent" "$root/sbin/kiln-agent"

image=$work/rootfs.ext4
truncate -s "$size" "$image"
# The filesystem has no journal, because a replay would affect benchmarks.
mke2fs -q -t ext4 -O ^has_journal -E root_owner=0:0 -L kiln-guest -d "$root" "$image"
mv "$image" "$out/rootfs-$architecture.ext4"
echo "built the $architecture root file system in $out"
