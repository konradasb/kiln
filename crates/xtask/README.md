# xtask

Development tasks of Kiln: checks, builds, tests and benchmarks.

**Runs on** the development machine and in CI · **Not part of a release** · **No `unsafe`**

## The problem

The development of Kiln involves more than a compiler. The code is edited on a Mac, but requires
Linux with KVM. The tests need a guest kernel and a root file system. The benchmarks need fixed
releases of Firecracker and Cloud Hypervisor. The SDKs for Go, Python and TypeScript have their own
tools.

`xtask` provides one command for each of these tasks, with the same behaviour on macOS, on Linux and
in CI. All 32 checks run in parallel (31 on Linux), and take 1 to 5 minutes.

The name follows a convention of the Rust community: `cargo xtask` is an alias for running this
program, so developers need no additional tool.

## Tasks

| Command | Purpose |
|---|---|
| `cargo xtask doctor` | the tools for development: versions, and how to install the missing ones |
| `cargo xtask generate-sdk-reference` | the reference of the SDKs, and the code of their guide, in `docs/sdk` |
| `cargo xtask generate-command-reference` | the reference of all commands, `docs/commands.md` |
| `cargo xtask check` | all checks of CI: format, lints, tests, documentation, dependencies and SDKs; with `-- NAME`, some of them |
| `cargo xtask build` | static release binary of `kiln`; with `--tests`, all tests as binaries for another machine |
| `cargo xtask build-guest` | guest kernel and root file system, built in containers |
| `cargo xtask pack-release` | all files of a release |
| `cargo xtask download-vmms` | downloads of Firecracker and Cloud Hypervisor |
| `cargo xtask generate-readme` | the generated parts of the main README and of the benchmark documentation |
| `cargo xtask test` | all tests, including those that need KVM; with `--kernel`, on [other host kernels](#how-it-works) |
| `cargo xtask coverage` | all tests, and the [share of lines](../../docs/test-coverage.md) of each crate that they execute |
| `cargo xtask fuzz` | the fuzz targets |
| `cargo xtask prove` | the [proofs with Kani](../../docs/decisions/0223-proofs-with-kani.md), in a container |
| `cargo xtask test-guides` | the commands of the quick start, the cookbook and `docs/DX-COMPARISON.md`, with the files of a new release |
| `cargo xtask distributions` | [Linux distributions with their own kernel](../../docs/guest-distributions.md): boot, and the features that depend on the guest |
| `cargo xtask cloud-images` | the same tests with the [cloud images of the distributions](../../docs/firmware.md#tested-images), which boot through UEFI firmware; only on x86-64 |
| `cargo xtask bench` | benchmarks, and the comparison with the published results |
| `cargo xtask regressions` | the comparison of a file of results with the published ones |
| `cargo xtask host …` | `sync` and `check` for the permanent lab host, `list` and `stop` for the AWS hosts |

The earlier names `guest`, `release`, `releases`, `guides`, `readme`, `sdk-reference` and
`command-reference` are hidden aliases of `build-guest`, `pack-release`, `download-vmms`,
`test-guides` and the three `generate-…` tasks. Scripts can still use them.

`test`, `coverage`, `fuzz`, `test-guides`, `distributions`, `cloud-images` and `bench` run in an
*environment*, which the option `--on` selects:

| Environment | Machine | Tasks |
|---|---|---|
| `lab` | the permanent lab host in `lab/host.json` | all |
| `mac` | an aarch64 Linux VM on an Apple silicon Mac | all except `bench` and `cloud-images` |
| `aws-intel`, `aws-amd`, `aws-arm` | a bare-metal AWS host, which exists only for the task | all |
| `local` | this Linux machine; the tests require KVM and root | all except `bench` |

The default is `lab` if `lab/host.json` exists, otherwise `local` on Linux and `mac` on a Mac. Git
ignores this file, because it contains the address of a private machine.
[`lab/host.example.json`](../../lab/host.example.json) is an example.

All generated files are in `.lab/` and `target/`, which Git ignores.

## How it works

**Environments.** A task describes a *job*: its files, a script or a benchmark, and the directories
with its results. The environment copies the files, runs the job by its own rules, and copies the
results to `.lab/results/<environment>/`, even after a failure. A new environment therefore changes
no task.

**The lab host.** A lab host is a machine with KVM. `xtask` compiles everything on the development
machine, copies the binaries with `rsync`, and runs them over SSH. The host requires no Rust
toolchain:

```mermaid
flowchart LR
    subgraph mac["development machine"]
        source["source code"] -->|cross-compile| binaries["static binaries"]
        results["logs and results"]
    end
    subgraph lab["lab host (Linux, KVM)"]
        directory["/var/lib/kiln-lab"] --> run["run tests or<br>benchmarks"]
    end
    binaries -->|rsync| directory
    run -->|rsync| results
```

A lab host can also have another purpose, which the field `shared` describes. Tests and fuzzing then
run at the lowest priority and with a memory limit, and `xtask` checks the listed services before
and after each job. Benchmarks run at normal priority, but do not use CPU 0.

**This machine.** `cargo xtask test --on local` runs the tests on a Linux machine with KVM. It uses
`sudo` to create `/var/lib/kiln-lab`, which other users can read, and to run the test script. The
developer owns the directory, and the build has no privileges.

**The Mac as a lab host.** The tests for aarch64 run on the development machine itself. A Mac with
an M3 or later supports nested virtualization, so a Linux VM on it has a working `/dev/kvm`.
[`lab/mac-vm/`](../../lab/mac-vm) contains a launcher for Apple's Virtualization.framework, and
[`lab/test-vm/`](../../lab/test-vm) a Dockerfile for the disk with Debian 13. `cargo xtask test --on
mac` proceeds as follows:

1. Build the launcher and the disk, if their sources have changed.
2. Cross-compile the tests, and put them in a directory that the VM shares.
3. Start the VM with a temporary copy of the disk. Its init process runs the script of the
   job, `lab/test-scripts/run-tests.sh`, copies the logs to the shared directory, and turns the VM
   off.

The VM has no network, exists only in the launcher's process, and changes no settings of the Mac. An
exit to KVM takes about 33 µs there, so guests are slow, and the VM is not suitable for benchmarks.
A run of all tests takes about 8 minutes on an M4. The arguments after `--` select tests: `cargo
xtask test --on mac -- vsock` takes less than a minute. A second run, also from another worktree,
waits for the end of the first, because two such VMs overload a Mac.

**Other host kernels.** `cargo xtask test --on lab --kernel 6.1,7.3` runs the tests in a VM on the
lab host, once for each kernel. Kiln runs this VM too, with nested virtualization, so the kernel of
the VM is the host kernel for the tests:

```text
 lab host, its own kernel
 └─ kiln run ── VM of lab/nested-vm: Debian 13, Linux 6.1
                └─ run-tests.sh ── tests and kiln
                                   └─ VMs of the tests
```

`host_kernels.rs` pins the packages of Linux 6.1, 6.12, 6.18 and 7.3, which come from Debian. Docker
builds the same disk as for the Mac, with this kernel, in `.lab/host-kernels/`. The VM requires an
x86-64 host. It has 6 GiB of memory and the CPUs of the host for tests, and no network. All tests on
all four kernels took 57 minutes on an Intel Pentium J5040, with 3 of its 4 CPUs.

Some tests cannot pass there. `host_kernels/expected_failures.rs` lists each of them with its
reason: a kernel feature that the older kernel lacks, or a limit of nested virtualization. These
tests still run, and the report for each kernel contains three lists:

- the expected failures, with their reasons;
- the tests that passed, although the list contains them;
- the unexpected failures, which are the only ones that make the task fail. They include a test
  program that crashed or exceeded its time limit.

The logs are in `.lab/results/lab/linux-VERSION/test-logs/`.

A guard, like that for AWS hosts, removes the VM and its directory `nested-vm` from the lab host
when the task ends, also after Ctrl-C. The lab host keeps the test programs, as after every other
task. A second run waits for this cleanup ([decision
0257](../../docs/decisions/0257-tests-on-other-host-kernels.md)).

**AWS hosts.** A task builds all programs first. It then starts a spot instance from a launch
template of [`lab/infrastructure/aws`](../../lab/infrastructure/aws/README.md), in the cheapest zone
with free capacity, and installs the packages for the tests. Another process of `xtask`, the
*guard*, terminates the host when the task ends:

```text
 xtask bench --on aws-arm ──── SSH ────► AWS host
        │                                   ▲
        │ pipe                              │ terminate-instances
        ▼                                   │
 xtask host guard ──────── aws ec2 ─────────┘
```

The environment variable `KILN_AWS_PROJECT` selects the resources of another account
([names](../../lab/infrastructure/aws/README.md#names)).

The guard waits for the end of the pipe, which the kernel closes even after Ctrl-C or SIGKILL. A
host also powers off after 4 hours, in case the development machine fails.

**Test coverage.** `cargo xtask coverage` compiles the tests and `kiln` with counters, and runs them
like `cargo xtask test`. Each process maps its counters from a file, so killed processes and
processes in a jail lose none. `xtask` then adds the counters of all files with the LLVM programs of
the Rust toolchain. It prints the share of executed lines of each crate, and writes
`.lab/coverage/lcov.info` for editors. Tests are not a part of the lines. After a failed test, the
report still appears, and the task fails. With `--publish`, a complete run without failures also
replaces the table in [`docs/test-coverage.md`](../../docs/test-coverage.md)
([decision 0233](../../docs/decisions/0233-test-coverage.md)).

**Checks.** `cargo xtask check` starts all checks at the same time. Each check that compiles code
has its own target directory, because Cargo locks this directory during a build. The report ends
with the output of the failed checks, and omits that of the others.

`cargo xtask check -- go python` runs only the checks with these words in their name, and requires
only their tools. The complete name of a check selects this check alone: `tests` are the Rust tests.
An unknown name prints the list.

**Disk space.** Cargo never removes outdated build output. Each task that builds therefore first
removes the largest output directories if they exceed 10 GiB, or if the disk has less than 15 GiB of
free space. Several tasks can run in one checkout: a task locks `.lab/build-output.lock` until its
end, and other tasks then remove nothing, because it may still have to copy its programs to a host.

**External programs.** The benchmarks and the SDK tests use programs from the internet. Their
versions and SHA-256 checksums are part of the source code. A file with a different checksum is
deleted and causes an error. The exception is `cloud-images`: distributions replace their images
every few weeks, so the task reads the checksums from the servers of the distributions.

**Cloud images.** The images have no guest agent. `cloud_images/seed_disk.rs` writes an ISO 9660
image with the agent and the files in [`guest/cloud-images`](../../guest/cloud-images), from which
`cloud-init` in the guest installs it. No other program is necessary for this, on macOS or on Linux.
The images and the seed disk are in `.lab/cloud-images`.

**Earlier releases.** The tests of upgrades run the programs and agents of the two minor releases
before the current version. `earlier_releases.rs` lists them with their checksums. The tests check
that `kiln` manages the VMs of these releases, restores their snapshots and works with their agents
([rules](../../docs/versions-and-support.md#stored-data-and-mixed-versions)). An architecture
without an earlier release has none of these tests.

**Generated documentation.** `cargo xtask generate-readme` generates these parts from
`docs/FEATURES.md` and the raw data in `docs/benchmarks/`:

- the feature tables and the benchmark chart of the main README;
- the comparison of the hosts and the results by release in `docs/BENCHMARKS.md`;
- the page with all results of each AWS host, for example `docs/benchmarks/aws-intel.md`.

A result appears in bold only if its 95% confidence interval does not overlap the intervals of the
other VMMs. A test fails if a file is out of date. To publish new results, copy `results.json` to
`docs/benchmarks/`, and name the file in `src/readme/published_results.rs`.

The table with the results by release needs only the files, one for each host and release. The name
of a file is its date and the page of its host, such as `2026-12-27-aws-intel.json`, and the version
comes from its content. Keep the files of earlier releases. A build between two releases reports the
version of the last one, so remove its file, or set `DEVELOPMENT_VERSION` while it is the current
one.

**Performance regressions.** `cargo xtask bench` compares the new results with the published ones of
the same processor, and fails if Kiln has become slower. A metric is a regression if both conditions
are met:

- The 95% interval is worse than the published one, without an overlap.
- This is also true after a correction for the host. Firecracker and Cloud Hypervisor are the same
  programs in both series, so a change of their results is a property of the host. Each of them
  gives one correction, and the metric must be worse after both.

The check also fails if the results cannot be parsed, or if they contain none of the published
metrics. It lists the published metrics that are missing. There is no comparison for a processor
without published results, or with the options `--runs` and `--vmms` of `kiln-bench`.

## Steps of a release

`docs/releases/unreleased.md` always exists, and collects the changes since the latest release. A
maintainer prepares the release in one commit:

1. Set the version in `Cargo.toml`, `sdk/python/pyproject.toml` and `sdk/typescript/package.json`,
   and update the three lock files. `cargo test -p xtask --test release_versions` finds a file with
   another version, and missing notes.
2. Rename `unreleased.md` to `VERSION.md`. Replace its comment with a summary of the release. Create
   a new `unreleased.md` with the comment only.
3. Add the version to `RELEASES` in `src/readme/changelog.rs`, and to `RELEASE_NOTES` in
   [`catalogue.ts`](../../site/source/documents/catalogue.ts). `cargo xtask generate-readme` then
   writes `CHANGELOG.md`.
4. If the previous release was a minor release, add it to `RELEASES` in `src/earlier_releases.rs`,
   with the checksums of its archives. Keep only the two latest minor releases.
5. Record the [stable interfaces](../../docs/versions-and-support.md#stable-interfaces) of the
   release with `KILN_RECORD_INTERFACES=1 cargo test -p xtask --test stable_interfaces`. The same
   test, without the variable, then refuses changes that would break its clients.

The tag `vVERSION` starts the [release workflow](../../.github/workflows/release.yaml), which tests
and publishes the files ([decision 0078](../../docs/decisions/0078-signed-releases.md)). If a job
fails for a reason outside of the repository, run the failed jobs again: the workflow replaces its
own draft, and never changes a published release.

After the publication, create the tag `sdk/go/vVERSION` for the same commit. Go finds the versions of
a module in a subdirectory by such tags. Another commit then points to the new release:

1. Replace `Formula/kiln.rb` with the file `kiln.rb` of the release.
2. Set the version in [`docs/verifying-releases.md`](../../docs/verifying-releases.md), and
   `LATEST_RELEASE` in [`repository.ts`](../../site/source/repository.ts).
3. Update the answers in [`questions.ts`](../../site/source/pages/main-page/questions.ts).

A test in `release_versions.rs` compares the versions in these files.

## How it fails

- **A program fails:** the error contains the complete command line and the exit status.
- **A tool is not installed:** the error contains the name of the program that could not be started.
- **A test skips itself**, for example because the machine has no suitable PCI device: it counts as
  successful. The output ends with a list of these tests, which is also in `test-logs/skipped-tests`.
- **A test fails:** the logs are copied to `.lab/results/<environment>/test-logs/` first.
- **An environment cannot run a task:** the error contains the reason, for example that the VM on
  the Mac is too slow for benchmarks.
- **A metric is worse than the published one:** the task fails after it has copied the results. The
  error lists the values of these metrics.
- **AWS has no spot capacity, or interrupts the instance:** the task fails. There is no fallback to
  an on-demand instance, which costs two to three times as much.
- **The guard cannot terminate a host:** it tries for ten minutes, and then prints an error.
  `cargo xtask host list` shows the hosts, and `cargo xtask host stop` terminates them.
- **The guard cannot remove the VM with another host kernel:** it also tries for ten minutes. The
  next run with `--kernel` removes the VM before it starts.
- **A service of the lab host is not healthy:** the task fails, even if all tests passed.

## Code map

| File | Contents |
|---|---|
| `main.rs` | the command line |
| `check.rs`, `check/` | the list of checks, their selection and their report |
| `build.rs`, `architecture.rs`, `process.rs` | release builds, architectures, and execution of programs |
| `build_output.rs` | the limits for the disk space of build output |
| `guest.rs` | the guest kernel and root file system |
| `environment.rs`, `environment/` | the environments: lab host, VM on a Mac, AWS hosts, and this machine |
| `kvm_tests.rs`, `sdk_tests.rs`, `example_tests.rs` | the tests, with those of the SDKs and of the example applications |
| `host_kernels.rs`, `host_kernels/` | the tests on other host kernels: packages, expected failures and report |
| `distributions.rs` | the distributions with their own kernel, which Docker builds |
| `cloud_images.rs`, `cloud_images/`, `firmware.rs` | the cloud images, their seed disk, and UEFI firmware |
| `coverage.rs`, `coverage/` | the share of lines that the tests execute |
| `guides.rs` | the commands of the quick start, the cookbook and the comparison with other VMMs |
| `fuzz.rs` | the fuzz targets |
| `bench.rs`, `regressions.rs` | benchmarks, and the comparison with the published results |
| `other_vmms.rs`, `earlier_releases.rs`, `pinned_download.rs` | downloads of other VMMs and of earlier releases of Kiln |
| `release_files.rs`, `node_package.rs` | the files of a release, and the tools of the TypeScript SDK |
| `readme.rs`, `readme/` | the generated parts of the main README and of the benchmark documentation |

The scripts in [`lab/`](../../lab/README.md) run in the environments. The benchmark harness is
[`kiln-bench`](../kiln-bench).

## Tests

```bash
cargo test -p xtask
```

In addition to unit tests, this crate contains the tests for the repository itself:

- `documentation_links.rs`: all links between documents lead to an existing file and heading.
- `lab_paths.rs`: the files in `lab/` that the tasks and the workflows name exist.
- `first_release.rs`: no text mentions a version of Kiln before 1.0.0.
- `fixed_upstream_bugs.rs`: the tests that `docs/research/fixed-upstream-bugs.md` mentions exist.
- `monitoring/`: the Grafana dashboard and the alert rules in `docs/monitoring` use only metrics and
  labels that Kiln exports.
- `sdk_licences.rs`: each SDK contains the licence.

## Decisions

- [0159](../../docs/decisions/0159-test-environments.md): test environments, and the option `--on`
- [0001](../../docs/decisions/0001-build-on-the-mac-run-on-the-lab-host.md): cross-compilation on
  the Mac, execution on the lab host
- [0006](../../docs/decisions/0006-how-benchmarks-compare-vmms.md): benchmark methodology
- [0025](../../docs/decisions/0025-fuzzing.md): fuzzing
- [0073](../../docs/decisions/0073-tests-on-other-processors.md): guest tests on GitHub-hosted
  runners
- [0077](../../docs/decisions/0077-what-a-release-consists-of.md): release contents and the quick
  start
- [0233](../../docs/decisions/0233-test-coverage.md): test coverage
- [0257](../../docs/decisions/0257-tests-on-other-host-kernels.md): tests on other host kernels
