# Root filesystems of Linux distributions with their own kernel, initramfs and init system, for
# `cargo xtask distributions`. Each stage up to `system` is one distribution.
#
# The tags are not pinned to a digest: the test applies to the current packages of a distribution.
ARG DISTRIBUTION=debian-13

FROM debian:13 AS debian-13
RUN apt-get update --quiet && apt-get install --yes --quiet --no-install-recommends \
    dbus initramfs-tools iproute2 "linux-image-cloud-$(dpkg --print-architecture)" \
    systemd-resolved systemd-sysv udev

FROM ubuntu:24.04 AS ubuntu-24.04
RUN apt-get update --quiet && apt-get install --yes --quiet --no-install-recommends \
    dbus initramfs-tools iproute2 linux-image-virtual systemd-resolved systemd-sysv udev zstd

FROM ubuntu:26.04 AS ubuntu-26.04
RUN apt-get update --quiet && apt-get install --yes --quiet --no-install-recommends \
    dbus initramfs-tools iproute2 linux-image-virtual systemd-resolved systemd-sysv udev zstd

FROM alpine:3.25 AS alpine-3.25
RUN apk add --no-cache busybox-mdev-openrc busybox-openrc iproute2 linux-virt mkinitfs openrc \
  && for service in devfs dmesg hwdrivers mdev; do rc-update add "$service" sysinit; done \
  && for service in bootmisc hostname modules networking sysctl syslog; do \
    rc-update add "$service" boot; \
  done \
  && rc-update add acpid default \
  && printf 'auto %s\niface %s inet %s\n' lo lo loopback eth0 eth0 dhcp >/etc/network/interfaces

# The initramfs of the following distributions contains only the drivers of the machine on which it
# was created, unless `hostonly` is `no`.
FROM fedora:44 AS fedora-44
RUN echo 'hostonly="no"' >/etc/dracut.conf \
  && dnf install --assumeyes --quiet --setopt=install_weak_deps=False \
    dbus-broker dracut iproute kernel-core systemd systemd-networkd systemd-resolved systemd-udev

FROM rockylinux/rockylinux:9 AS rocky-9
RUN echo 'hostonly="no"' >/etc/dracut.conf \
  && dnf install --assumeyes --quiet --setopt=install_weak_deps=False \
    dracut iproute kernel-core NetworkManager systemd systemd-udev

FROM rockylinux/rockylinux:10 AS rocky-10
RUN echo 'hostonly="no"' >/etc/dracut.conf \
  && dnf install --assumeyes --quiet --setopt=install_weak_deps=False \
    dracut iproute kernel-core NetworkManager systemd systemd-udev

# The driver for shared directories is in the package with extra modules.
FROM amazonlinux:2023 AS amazon-2023
RUN echo 'hostonly="no"' >/etc/dracut.conf \
  && dnf install --assumeyes --quiet --setopt=install_weak_deps=False \
    dracut iproute kernel6.12 kernel6.12-modules-extra \
    systemd systemd-networkd systemd-resolved systemd-udev

# The configuration of the distribution sets `hostonly`, and overrides /etc/dracut.conf.
FROM opensuse/leap:16.1 AS opensuse-16.1
RUN mkdir -p /etc/dracut.conf.d \
  && printf 'hostonly="no"\nhostonly_cmdline="no"\n' >/etc/dracut.conf.d/90-generic.conf \
  && zypper --non-interactive --quiet install --no-recommends \
    dbus-1 dracut iproute2 kernel-default systemd systemd-networkd systemd-resolved udev

# The image exists only for x86-64. The base system contains systemd and iproute2. Pacman restricts
# its downloads with Landlock and seccomp, which are missing if Docker emulates the processor.
FROM archlinux:base AS arch
RUN pacman --sync --refresh --sysupgrade --noconfirm --noprogressbar --disable-sandbox \
    linux mkinitcpio

FROM ${DISTRIBUTION} AS system
COPY --from=programs --chmod=755 kiln-agent /usr/sbin/
COPY --from=packages kiln-agent.service /tmp/files/
COPY kiln-agent.initd prepare.sh /tmp/files/
RUN sh /tmp/files/prepare.sh && rm -r /tmp/files
