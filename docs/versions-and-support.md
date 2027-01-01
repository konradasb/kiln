# Versions and support

This document defines which releases receive fixes, what stays compatible between them, and how
features are removed.

## Version numbers

Kiln uses [semantic versioning](https://semver.org). All parts of a release have the same version:
the program, the agent, the packages and the SDKs.

| Release | Contents |
|---|---|
| Patch, such as 1.0.1 | fixes only |
| Minor, such as 1.1.0 | new features and fixes |
| Major, such as 2.0.0 | also incompatible changes |

The [release notes](releases) list each incompatible change under its own heading, with the
necessary steps.

## Supported releases

| | Receives |
|---|---|
| The latest minor release | all fixes |
| The minor release before it, and any other for six months after its publication | fixes for vulnerabilities, crashes and data loss |
| The last minor release of the previous major version, for one year after the new major version | the same |

[SECURITY.md](../SECURITY.md) explains how to report a vulnerability. The fix is released for all
supported releases on the same day, together with an advisory.

## Stable interfaces

The following interfaces change only in a compatible way within a major version.

| Interface | Compatible changes | Reference |
|---|---|---|
| VM spec | new optional fields and new values | [INTERFACE.md](INTERFACE.md#the-spec) |
| HTTP API `/v1` | new requests, optional fields, events and values | [api.md](api.md#compatibility) |
| Command line | new commands and flags, new fields in the output of `--output json` | [INTERFACE.md](INTERFACE.md) |
| Error codes and exit codes | new codes. A code never changes its meaning | [errors.md](errors.md) |
| Metrics | new metrics and labels | [metrics.md](metrics.md) |
| SDKs | new types, functions, optional parameters and struct fields | [SDK guide](sdk/README.md) |
| Protocols of memory servers and disk servers | new versions, which both sides negotiate | [memory](memory-server-protocol.md#versions), [disks](disk-server-protocol.md#versions) |

Clients must ignore unknown fields and events, and must handle unknown values and error codes. Check
for features in `GET /v1/version`, not for version numbers.

These are not interfaces, and can change in every release:

- the output of commands without `--output json`, the text of errors, and logs;
- the crates in this repository other than `kiln-sdk`;
- system calls, threads and temporary files of the process;
- performance: the [benchmarks](BENCHMARKS.md) are results, not guarantees.

A fix for a vulnerability can break these rules, if there is no compatible fix. The release notes
then say so.

## Stored data and mixed versions

| Data | Compatibility |
|---|---|
| Snapshots | A release reads all snapshots of its major version and of the previous one ([details](snapshot-format.md#version-compatibility)) |
| Records of [background VMs](operations.md#restart-of-the-host) | Every later release of the same major version reads them |
| Overlays | Every later release reads them ([format](overlay-format.md)) |
| Live migration | The destination has the same version of Kiln as the source, or a later one ([requirements](migration.md)) |
| Agent in the guest | `kiln` works with the agents of at least the two minor releases before it, because a restored guest contains an old agent. It also works with a later agent within these releases |
| SDK | Works with every `kiln` of the same or a later version, within the major version |

An older release does not read snapshots, overlays and disks of a newer format. It reports an error,
and does not change them. [Downgrades](operations.md#downgrades) explains what it does with the
background VMs of a newer release.

A restored or migrated guest keeps its virtual hardware. A new version of Kiln can add devices or
CPU features only for VMs that it starts from the beginning.

## Removal of features

A stable feature is removed only in a major version, and in these steps:

1. A minor release marks the feature as deprecated in the documentation and in the release notes,
   and names the replacement. `kiln` logs a warning when it is used, if Kiln can detect the use.
2. The feature works for at least two more minor releases and six months.
3. The next major version removes it.

## Hosts and guests

- **Architectures:** x86-64 with Intel and AMD processors, and aarch64.
- **Host kernel:** Linux 6.12 or later is recommended. [Older kernels](#host-kernels) from Linux 6.1
  run VMs without some of the features.
- **Mac:** macOS 26 or later on Apple silicon, with [fewer features](macos.md#missing-features). CI
  does not boot guests on macOS.
- **Guest kernel:** tests run with Linux 6.18, and with the kernels of [common
  distributions](guest-distributions.md). Kiln has only virtio devices and other standard
  hardware, so guests need no patches.
- **SDKs:** Go in the two versions that the Go project supports, Python from 3.11, and Node.js from
  22.2. A minor release can drop a version that its own project no longer supports.

A bug on another host or guest is still a bug. Please [report
it](https://github.com/konradasb/kiln/issues/new/choose).

### Host kernels

All tests run on Linux 6.12 before each release, and in CI on the kernel of Ubuntu 26.04. On x86-64,
they also ran on Linux 6.1, 6.18 and 7.3, in a VM with nested virtualization. A host with an older
kernel lacks these features:

| Feature | Host kernel |
|---|---|
| Landlock rules for abstract Unix sockets, as [defence in depth](threat-model.md) | Linux 6.12 |
| Memory from a [memory server](memory-server-protocol.md), and a start of the guest before its kernel is in memory | Linux 6.8 |
| Record of the [working set](snapshots.md#working-sets) of a guest | Linux 6.7 |
| Huge pages for the memory of a VM again after its [clones](forks.md) have ended, without a scan by the host | Linux 6.7 |
| A second start with [reserved huge pages](memory.md#huge-pages) that allocates only the used pages | Linux 6.7 |
| Landlock rules for TCP connections, as defence in depth | Linux 6.7 |
| [CPU profiles](cpu-profiles.md#aarch64) on aarch64 that hide features | Linux 6.7 |
| [Extended attributes](shared-directories.md#extended-attributes) of a shared directory on `tmpfs` | Linux 6.6 |
| Segmentation of UDP packets by the host | Linux 6.2 |

Distributions backport features to older kernels. `kiln doctor` therefore tests Landlock, memory
servers and the record of working sets on the host, instead of comparing its version. It does not
check the other features in this table.
