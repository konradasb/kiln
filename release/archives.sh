#!/usr/bin/env bash
# Packs kiln-ARCH.tar.gz and kiln-guest-ARCH.tar.gz.
#
#   ./archives.sh x86_64|aarch64 PARTS OUT
#
# PARTS is the directory that pack.sh describes. The architecture of this machine does not matter,
# because the script runs no program of the guest.
set -euo pipefail

usage='usage: archives.sh x86_64|aarch64 PARTS OUT'
architecture=${1:?$usage}
licences=${2:?$usage}
parts=$licences/$architecture
out=${3:?$usage}
here=$(cd "$(dirname "$0")" && pwd)

release=v3.25
size=1G
export SOURCE_DATE_EPOCH=0

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/root

# Packs a directory, with nothing of this machine in the archive: pack NAME DIRECTORY [OPTION...]
pack() {
  tar --create "${@:3}" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
    --directory "$work" "$2" | gzip -9n >"$out/$1"
}

install -d "$root/etc/apk/keys"
cp "/usr/share/apk/keys/$architecture/"* "$root/etc/apk/keys/"
printf 'https://dl-cdn.alpinelinux.org/alpine/%s/%s\n' \
  "$release" main "$release" community >"$root/etc/apk/repositories"
guest_apk=(apk --root "$root" --arch "$architecture" --no-cache)
"${guest_apk[@]}" --initdb --no-scripts --quiet add alpine-base python3
"${guest_apk[@]}" list --installed | sort >"$work/packages"
# It has the time of this.
rm "$root/var/log/apk.log"

# apk's scripts, which would link busybox's applets, cannot run here. This container
# has the same busybox.
busybox --list-full | while read -r applet; do
  [[ -e $root/$applet || -L $root/$applet ]] || ln -s /bin/busybox "$root/$applet"
done
install -m 755 "$parts/kiln-agent" "$root/usr/sbin/kiln-agent"
install -m 644 "$here/guest/inittab" "$here/guest/motd" "$root/etc/"
install -m 755 "$here/guest/start" "$root/etc/start"
install -D -m 755 "$here/guest/power-button" "$root/etc/acpi/PWRF/00000080"
echo guest >"$root/etc/hostname"
# The kernel writes there which name server Kiln's network has.
ln -sf /proc/net/pnp "$root/etc/resolv.conf"

guest=$work/guest
mkdir "$guest"
install -m 644 "$parts/vmlinux" "$parts/config" "$work/packages" "$here/guest/README" "$guest/"
install -m 644 "$here/kernel/COPYING" "$guest/"
# Kiln does not read the holes of a kernel image, so a sparse image starts faster.
fallocate --dig-holes "$guest/vmlinux"
truncate -s "$size" "$guest/rootfs.ext4"
# Every guest that starts from it has the same identifiers in any case.
mke2fs -q -t ext4 -L kiln-guest -U 6b696c6e-0000-4000-8000-000000000000 \
  -E root_owner=0:0,hash_seed=6b696c6e-0000-4000-8000-000000000001 \
  -d "$root" "$guest/rootfs.ext4"

mkdir -p "$work/kiln/kernel"
install -m 755 "$parts/kiln" "$parts/kiln-agent" "$work/kiln/"
install -m 644 "$licences/LICENSE" "$licences/NOTICE" "$work/kiln/"
# The kernel for VMs from container images.
install -m 644 "$parts/vmlinux" "$work/kiln/"
install -m 644 "$here/kernel/README" "$here/kernel/COPYING" "$parts/config" "$work/kiln/kernel/"

# The archive of the program has no sparse files, because the `tar` of BusyBox cannot unpack them.
# The disk image of the guest would occupy 1 GiB without holes, so its archive needs GNU tar.
pack "kiln-$architecture.tar.gz" kiln
pack "kiln-guest-$architecture.tar.gz" guest --sparse
