#!/bin/sh
# Prepares a distribution for a VM, in the way of an administrator: installs the guest agent as a
# service, configures DHCP, and copies the kernel and its initramfs to /kiln.
#
# This script runs in the container of the distribution, which may have no Bash.
set -eu
cd /tmp/files

# The root filesystem is already mounted, and the entries of some container images are for others.
: >/etc/fstab

if command -v systemctl >/dev/null; then
  cp kiln-agent.service /etc/systemd/system/
  systemctl enable kiln-agent.service
  if [ -e /usr/lib/systemd/systemd-networkd ]; then
    printf '[Match]\nType=ether\n\n[Network]\nDHCP=yes\n' >/etc/systemd/network/80-dhcp.network
    systemctl enable systemd-networkd.service
  fi
  systemctl set-default multi-user.target
  # At the first boot, this service of some distributions waits for answers on the console.
  systemctl mask systemd-firstboot.service
else
  install -m 755 kiln-agent.initd /etc/init.d/kiln-agent
  rc-update add kiln-agent default
fi

version=$(ls /lib/modules)
if command -v dracut >/dev/null; then
  # Without the option, the initramfs has only the drivers for the machine of this container.
  dracut --no-hostonly --force --quiet --kver "$version" "/boot/initramfs-$version.img"
elif command -v mkinitcpio >/dev/null; then
  # `autodetect` selects drivers in the same way. `kms` would then add those of all graphics cards.
  mkinitcpio --kernel "$version" --skiphooks autodetect,kms \
    --generate "/boot/initramfs-$version.img"
fi

# Copies the first of these files that exists.
copy_first() {
  to=$1
  shift
  for file in "$@"; do
    if [ -e "$file" ]; then
      cp "$file" "$to"
      chmod 644 "$to"
      return
    fi
  done
  echo "none of these files exists: $*" >&2
  return 1
}
mkdir /kiln
copy_first /kiln/kernel "/boot/vmlinuz-$version" "/lib/modules/$version/vmlinuz" \
  "/lib/modules/$version/Image" /boot/vmlinuz-virt
copy_first /kiln/initramfs "/boot/initrd.img-$version" "/boot/initramfs-$version.img" \
  /boot/initramfs-virt
