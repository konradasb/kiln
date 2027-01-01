# 0102: Distribution packages

**Context.** Kiln was available only as an archive with two static programs. Administrators expect a
package that installs the manual pages and completions too, and that the package manager can remove.
Firecracker has no packages (#5344). Cloud Hypervisor has deb and rpm packages from the Open Build
Service.

**Choice.** Each release contains these files, which `cargo xtask pack-release` makes:

- **`kiln-ARCH.deb` and `kiln-ARCH.rpm`** for x86_64 and aarch64, 3.5 MB each: `kiln`,
  its manual pages, and completions for bash, zsh and fish. The packages have no dependencies,
  because `kiln` is static. They recommend passt, which networks without root privileges need, and curl for the template of
  a service.
- **`kiln-agent-ARCH.deb` and `kiln-agent-ARCH.rpm`** for guest images: the agent and its systemd
  unit. The package enables the unit with a symbolic link instead of a script, so it can be
  installed while an image is built. The unit starts only inside a VM, because the agent executes
  commands as root.
- **`kiln.rb`, a Homebrew formula** for Linux and for the client on macOS
  ([0156](0156-macos-client-in-releases.md)). After a release it is copied to `Formula/`, which
  makes this repository a Homebrew tap. The checksum of an archive is not known before its release.

One program, [nfpm](https://nfpm.goreleaser.com), makes both package formats from one description.
The file names have no version, so that a link to the latest release stays valid. The same programs
always give the same packages.

**Tests.** `release/try-packages.sh` installs the packages in containers without a network, checks
their files, and removes them: on Debian 12 and 13, Ubuntu 24.04 and 26.04, Fedora 43 and AlmaLinux
9. With the files of an earlier release as its second argument, it installs that release first, and
upgrades it. Files of an administrator, such as drop-in files of the units, must survive the upgrade
and the removal. It installs the formula in Homebrew's own container. The KVM workflow runs this
script each night and for each release, also with the packages of the latest release. The first run
found that the rpm packages left an empty directory behind. A Debian 13 guest with the package and systemd was tested by hand:
`kiln exec` reached it.

**Rejected.**

- *`dpkg-buildpackage` and `rpmbuild`.* They would need two descriptions, and compile Kiln once more
  instead of packing the programs that were tested.
- *A package repository for `apt` and `dnf`.* It needs a host and a signing key. This can follow
  once the repository is public.
- *An enabled systemd unit for `kiln`.* There is no daemon. The packages contain a template for
  services with one VM each and a timer for [metrics](../metrics.md#a-timer-for-the-node-exporter),
  both disabled. The administrator enables them for the VMs and the host that need them.
- *Scripts in the packages* that create a user or change `/dev/kvm`. `kiln doctor` explains what is
  missing.

**Known limits.**

- Only `kiln` itself can write its manual pages, so one of the packed architectures must be that of
  the machine. `cargo xtask pack-release` therefore packs both architectures by default, and the
  packages of both contain the pages of one build. With `--architecture` for the other architecture,
  the command omits the packages and prints a message.
- The runners of GitHub test only the packages for x86-64. Those for aarch64 are tested on a Mac, in
  arm64 containers.
- The packages are not signed, for the reason in [decision 0078](0078-signed-releases.md).
