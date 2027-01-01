# Contributing to Kiln

Bug reports, fixes, documentation and measurements are welcome.

- **A question or an idea:** ask on [Slack][slack] or in the
  [discussions](https://github.com/konradasb/kiln/discussions).
- **A first contribution:** choose a [good first
  issue](https://github.com/konradasb/kiln/labels/good%20first%20issue), and comment that you work
  on it.
- **A bug:** open an issue with the [bug form](https://github.com/konradasb/kiln/issues/new/choose).
- **A vulnerability:** follow the [security policy](SECURITY.md), and do not open an issue.
- **A small fix:** open a pull request directly.
- **A feature, or a change of an interface or a file format:** open an issue first. The design is
  easier to change before the code exists. [FEATURES.md](docs/FEATURES.md) lists the existing,
  planned and deferred features.

Participants follow the [code of conduct](CODE_OF_CONDUCT.md). [GOVERNANCE.md](GOVERNANCE.md)
defines who decides, and how a contributor becomes a maintainer.

[slack]: https://join.slack.com/t/kilncommunity/shared_invite/zt-4m3kcboea-mf3Z6uUUmjODMKY8mU2g9w

## Development environment

Linux and macOS are supported. A Mac compiles and checks all code, but runs only the tests that do
not need Linux.

[rustup](https://rustup.rs) installs the toolchain in `rust-toolchain.toml`. Homebrew installs the
programs of its `rustup` outside of `PATH`. Without the next line, the shell does not find `cargo`:

```bash
export PATH="$(brew --prefix rustup)/bin:$PATH"    # only for the rustup of Homebrew
```

This command lists the other tools, and how to install those that are missing:

```bash
cargo xtask doctor
```

| Tool | Purpose |
|---|---|
| clang and `llvm-ar` | compile the cryptography of the TLS feature |
| [cargo-deny](https://github.com/EmbarkStudios/cargo-deny) | checks licences and advisories |
| Go | [`sdk/go`](sdk/go) |
| [uv](https://docs.astral.sh/uv/) | [`sdk/python`](sdk/python) and the lint of the workflows |
| Node.js 22.13 | [`sdk/typescript`](sdk/typescript), and the website in [`site`](site) |
| cargo-zigbuild and zig | compile the fuzz targets on macOS, and the files of a release |
| `llvm-tools` | the component of the Rust toolchain that `cargo xtask coverage` needs |
| Docker | builds the guest and runs the proofs; on macOS, also runs the Go tests for Linux |

If `llvm-ar` is missing on Linux, GNU `ar` works too:

```bash
export AR_x86_64_unknown_linux_musl=ar AR_aarch64_unknown_linux_musl=ar
```

## Checks

```bash
cargo fmt
cargo xtask check
cargo xtask check -- go    # only the checks with `go` in their name
```

`cargo xtask check` runs every check of the *Check* workflow except fuzzing: formats, lints for both
architectures, unit tests, concurrency models, documentation and dependencies. On Linux, `cargo
xtask fuzz --on local --seconds 10` fuzzes each target briefly.

`cargo xtask prove` proves with [Kani](https://model-checking.github.io/kani/) that addresses and
offsets from a guest stay in bounds. It runs in a container. Run it after a change of code that has
a module `proofs`, for example `cargo xtask prove queue::proofs`.

## Tests with KVM

Tests that boot guests have the attribute `#[ignore]`, so `cargo test` skips them. A maintainer can
run them for a pull request on GitHub's runners with the label `kvm-tests`.

To run them on your own machine:

```bash
cargo xtask test            # all tests
cargo xtask test -- vsock   # the tests with `vsock` in their name
```

- **On Linux,** the machine needs KVM and `sudo`. The network tests need [passt](https://passt.top).
  The tests run as root in `/var/lib/kiln-lab`, create network interfaces and namespaces, and raise
  `vm.nr_overcommit_hugepages` during the run. Prefer a machine without other work.
- **On a Mac with an M3 or later,** the tests run in a Linux VM, which exists only during the run.
  No setting of the Mac changes.
- **On another host over SSH,** copy `lab/host.example.json` to `lab/host.json` and adapt it. The
  host needs KVM, but no toolchain.

`cargo xtask coverage` runs the tests in the same environments, and reports which share of the lines
of each crate they execute. Editors can display the file `.lab/coverage/lcov.info`, for example to
find the lines of a new feature that no test reaches. The [published
numbers](docs/test-coverage.md) are from a run of all tests.

`lab/test-scripts/soak.py` searches for leaks on a Linux host. For hours, it creates, forks, saves,
restores, migrates and removes VMs, and compares the host before and after each round.

The first run builds the guest kernel in a container, which takes several minutes. The logs are in
`.lab/results/<environment>/test-logs`.

## Code

The [code standard](docs/code-standard.md) has all rules. The most important rules:

- **The guest is hostile.** Validate every value that a guest controls. No action of a guest may
  panic the VMM, block other devices or allocate memory without a limit.
- **`unsafe` stays in small modules.** Every block has a `// SAFETY:` comment with the proof.
- **Names are full words,** and units are part of the type or the name.
- **Comments explain why,** not what.
- **Every fix has a test** that fails without the fix. New parsers and device paths also need a
  property test or a fuzz target.
- **Dependencies are few.** Explain a new dependency in the pull request.
- **The website publishes the documentation.** List a new guide or decision record as
  [its README](site/README.md#pages) explains.
- **Generated files are not edited.** `cargo xtask generate-readme` writes the tables of the README.
  The READMEs of the [Python](sdk/python/README.md) and [TypeScript](sdk/typescript/README.md) SDKs
  name their generators.

The [codebase guide](docs/codebase.md) shows how the crates depend on each other and where common
changes belong. The [architecture](docs/ARCHITECTURE.md) explains the design, and each crate has a
README with the background. The [decision records](docs/decisions) explain the reasons. A change that
departs from a decision adds a record with the next number.

A claim about performance needs a measurement by [the published method](docs/BENCHMARKS.md).

## Coding agents

[AGENTS.md](AGENTS.md) contains the instructions for coding agents, and `CLAUDE.md` imports it. Put
your own instructions into `CLAUDE.local.md`, which Git ignores. You are responsible for every line
of your pull request, whoever wrote it.

## Pull requests

- One pull request has one purpose. Each commit builds and passes the checks.
- Commit subjects follow [Conventional Commits](https://www.conventionalcommits.org) with a capital
  letter: `fix(virtio-net): Validate the queue size before activation`. The body explains the reason
  for the change.
- Documentation, `kiln --help`, the OpenAPI document and the SDKs change in the same pull request as
  the behaviour.
- A change that users notice adds a list item to
  [docs/releases/unreleased.md](docs/releases/unreleased.md). [CHANGELOG.md](CHANGELOG.md) contains
  only releases, and does not change.
- CI must pass before a merge.

## Licence

Contributions are licensed under the [Apache License 2.0](LICENSE), as its section 5 describes.
There is no contributor licence agreement.

## Issue tracker

Report bugs and request features in [GitHub issues](https://github.com/konradasb/kiln/issues).
