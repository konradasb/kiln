# The root filesystem of the Linux VMs that run the KVM tests: the VM on a Mac, and the VM with
# another host kernel on a lab host. The distribution and the default kernel version are those of the
# x86-64 lab host.
#
# The Debian packages in the build context `kernel` replace the default kernel. Without this context,
# the empty stage of the same name takes its place.
FROM scratch AS kernel

FROM debian:13@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c AS host
RUN apt-get update --quiet \
  && apt-get install --yes --quiet --no-install-recommends \
    curl e2fsprogs initramfs-tools iproute2 kmod nftables openssl passt procps python3 udev \
    util-linux-extra zstd \
  && rm -rf /var/lib/apt/lists/*
# The initramfs needs every module that can be required to find the disk.
RUN --mount=from=kernel,target=/kernel \
  packages=$(find /kernel -name '*.deb') \
  && apt-get update --quiet \
  && apt-get install --yes --quiet --no-install-recommends \
    ${packages:-linux-image-cloud-$(dpkg --print-architecture)} \
  && rm -rf /var/lib/apt/lists/*
COPY run-job-as-init.sh /sbin/run-job-as-init
RUN mkdir -p /share /var/lib/kiln-lab

FROM debian:13@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c
RUN apt-get update --quiet \
  && apt-get install --yes --quiet --no-install-recommends e2fsprogs \
  && rm -rf /var/lib/apt/lists/*
COPY --from=host / /host
COPY build.sh /build.sh
