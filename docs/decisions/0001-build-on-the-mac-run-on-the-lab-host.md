# 0001: Cross-compilation on the Mac, execution on the lab host

**Context.** Code is edited on a 10-core arm64 Mac. The first lab host has 4 slow cores and other
services.

**Options.**

1. Copy the source to the host and build there.
2. Cross-compile on the Mac with `cargo zigbuild`.
3. Cross-compile on the Mac with the Rust toolchain's own `rust-lld`.

**Choice.** Option 3. The host receives only finished static binaries.

**Why.** Release builds take seconds, and the host stays free for tests and benchmarks. The musl
targets ship their own C runtime, so `rust-lld` links them without any other tool. If a dependency
ever needs a C compiler, option 2 is the fallback. The guest kernel is cross-built in a container
for the same reason: it takes about two minutes on the Mac.
