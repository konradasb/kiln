# 0156: macOS client in releases

**Context.** The commands for remote VMs work on macOS ([0152](0152-client-commands-on-macos.md)),
but a user had to build the client from source. The release job runs on Linux, because GitHub
charges about ten times as much for a macOS runner, and because the job needs Docker.

**Choice.** Each release contains `kiln-macos-aarch64.tar.gz` with `kiln` for Apple Silicon, 2.2 MB
unpacked. `cargo xtask pack-release` builds it with `cargo zigbuild`, which contains the interfaces
of the system libraries. The build therefore needs neither a Mac nor the SDK of Apple. The Homebrew
formula installs the client on macOS, with its manual pages and completions.

- **The tools are pinned.** `release/zig-requirements.txt` contains the versions and the checksums
  of zig and `cargo-zigbuild`. The workflow installs them from PyPI with `uv`, which the release job
  already uses.
- **The signature is ad hoc.** The linker adds it, because an Apple Silicon Mac runs no program
  without one. It does not identify an author.

**Tests.** The program was built in a Debian 13 container without the SDK, and ran on macOS 26.5.
`remote_commands.rs` tests the commands on macOS with a build of the same source.

**Rejected.**

- *A macOS runner.* It costs more, and the release files would come from two jobs.
- *A program for Intel Macs.* Apple no longer sells them, and macOS 26 is the last version for them.
- *Notarisation by Apple.* It needs a paid developer account. `curl` and Homebrew do not mark their
  files as quarantined, so macOS runs the program. A download with a browser requires
  `xattr -d com.apple.quarantine kiln`.
