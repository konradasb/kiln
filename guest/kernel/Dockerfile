# The toolchain for the guest kernel, for both architectures.
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
RUN apt-get update \
  && apt-get install -y --no-install-recommends \
    bc bison ca-certificates curl flex gcc gcc-aarch64-linux-gnu \
    gcc-x86-64-linux-gnu libc6-dev libelf-dev libssl-dev make patch python3 xz-utils \
  && rm -rf /var/lib/apt/lists/*
