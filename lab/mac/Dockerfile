# The root filesystem of the Linux VM that runs the KVM tests on a Mac. The distribution and the
# kernel version are those of the x86-64 lab host.
FROM debian:13@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c AS host
# The initramfs needs every module that can be required to find the disk.
RUN apt-get update --quiet \
  && apt-get install --yes --quiet --no-install-recommends \
    curl e2fsprogs initramfs-tools iproute2 kmod linux-image-cloud-arm64 nftables openssl passt \
    procps python3 udev util-linux-extra zstd \
  && rm -rf /var/lib/apt/lists/*
COPY run-job-as-init.sh /sbin/run-job-as-init
RUN mkdir -p /share /var/lib/kiln-lab

FROM debian:13@sha256:db311a288aef4e4e0a3c2c1de9a948150774c7a16ac449fc117c899faff8902c
RUN apt-get update --quiet \
  && apt-get install --yes --quiet --no-install-recommends e2fsprogs \
  && rm -rf /var/lib/apt/lists/*
COPY --from=host / /host
COPY build.sh /build.sh
