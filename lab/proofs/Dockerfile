# Kani, for `cargo xtask prove`, with the toolchain that this version of Kani requires.
FROM rust:1.100.1-slim-trixie@sha256:ad7ede69a91f2774ba938f9beeb7971568f056854f269b7be7b27cfb4d72062e
ENV KANI_VERSION=0.69.0 KANI_HOME=/opt/kani
RUN apt-get update --quiet \
  && apt-get install --yes --quiet --no-install-recommends ca-certificates curl \
  && rm -rf /var/lib/apt/lists/*
# `cargo kani setup` would download the same archive without a comparison of its checksum.
RUN case "$(uname -m)" in \
    aarch64) sum=dbf9545e7a4d9c0daeb0e66ac095c3d9dd42aeb89acb976ccf942d41ea6925ec ;; \
    x86_64) sum=1e1085ea784c153027bc0160b37fc530efbebad31751158f2a8063684de23e35 ;; \
  esac \
  && releases=https://github.com/model-checking/kani/releases/download \
  && curl -fsSL -o /tmp/kani.tar.gz \
    "$releases/kani-$KANI_VERSION/kani-$KANI_VERSION-$(uname -m)-unknown-linux-gnu.tar.gz" \
  && echo "$sum  /tmp/kani.tar.gz" | sha256sum --check \
  && cargo install --locked kani-verifier --version "$KANI_VERSION" \
  && cargo kani setup --use-local-bundle /tmp/kani.tar.gz \
  && rm /tmp/kani.tar.gz
