# 0077: Release contents and the quick start

**Context.** A new user should have a running VM within five minutes. Kiln boots kernels and images,
and most people have neither at hand. Container images were not supported at the time of this
decision. [0200](0200-oci-images.md) added them, with a kernel in the archive of the program.

**Choice.**

- **Two archives and their checksums:** `kiln-x86_64.tar.gz` with `kiln` and `kiln-agent`, 3 MB, and
  `kiln-guest-x86_64.tar.gz` with a kernel and an image, 30 MB. `cargo xtask pack-release` packs
  them in a container, without the build machine's time or user.
- **The guest is for trying Kiln.** It is Alpine with `apk`, Python and `kiln-agent`, started by
  busybox's `init`, so that it boots immediately. Python is included because running third-party code
  is what most users come for. It has 1 GiB of space, which costs nothing until used.
- **It is not the test guest,** whose init process is a test program.
- **The quick start needs no root and installs nothing.** For that reason, it has no network.
- **`lab/test-scripts/follow-guide.sh` runs the README's own commands,** so the two cannot diverge.
  Only the download address differs. The script fails after five minutes; excluding the download, it
  takes 2 s on the lab host. The KVM workflow runs it every night that has changes, and for each
  release.

**Licences.** The guest archive includes the kernel configuration, and states where to find the
sources of the kernel and of all packages. The source of the kernel is a file of the release
([0200](0200-oci-images.md)).
