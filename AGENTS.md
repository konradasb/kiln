# Instructions for coding agents

Kiln is a virtual machine monitor for Linux and KVM, written in Rust. Its guests run untrusted code,
so correctness and isolation come before convenience.

Read these before you change code:

- [docs/code-standard.md](docs/code-standard.md): the rules for code, comments, documentation and
  commits. Every change must meet them.
- [docs/codebase.md](docs/codebase.md): the crates, how they depend on each other, and the places of
  common changes.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): the design of the VM process.
- The `README.md` of each crate that you change.

[CONTRIBUTING.md](CONTRIBUTING.md) lists the tools to install, and what to do if `cargo` is missing.

## Limits

- Work on a branch. Do not push to `main`, publish releases, or start GitHub workflows.
- Commit, push and open pull requests only if your user asks for it.
- A feature, or a change of an interface or a file format, needs an issue first. Ask your user for
  it. A small fix needs none.
- Do not run tasks on lab hosts or AWS hosts (`--on lab`, `--on aws-…`) unless your user asks for
  it. AWS hosts cost money.
- `cargo xtask test` and `cargo xtask coverage` on Linux run as root and change settings of the
  machine. Ask your user first.
- Report a vulnerability to your user, and not in an issue, a commit message or a pull request. See
  [SECURITY.md](SECURITY.md).

## Commands

| Command | Purpose | Duration |
|---|---|---|
| `cargo xtask doctor` | missing tools, with their installation | seconds |
| `cargo clippy -p CRATE --all-targets --target x86_64-unknown-linux-musl` | lints of one crate, also on a Mac | seconds |
| `cargo test -p CRATE` | unit tests of one crate; on a Mac, some crates have none | seconds |
| `cargo xtask check` | everything that CI checks | 1 to 5 minutes |
| `cargo xtask check -- NAME` | the checks with this name: `go`, `python` or `typescript` for an SDK, `website` for `site` | seconds |
| `cargo xtask generate-readme` | the changelog, the generated parts of the README and the benchmark pages | seconds |
| `cargo xtask generate-sdk-reference` | the pages in `docs/sdk`, after a change of an SDK | seconds |
| `cargo xtask generate-command-reference` | `docs/commands.md`, after a change of a command; needs Docker on a Mac | 1 minute |
| `cargo xtask test -- FILTER` | tests that boot guests; needs KVM | minutes |
| `cargo xtask coverage` | the share of the lines of each crate that all tests execute; needs KVM | minutes |
| `cargo xtask fuzz TARGET --seconds 20` | one fuzz target | 1 minute |
| `cargo xtask prove NAME` | the proofs with `NAME` in their name; needs Docker | 1 minute |

Run `cargo fmt` and `cargo xtask check` before you report a change as finished. A test that needs
KVM has the attribute `#[ignore]`: say so if you could not run it.

After a change of `docs/openapi.json`, `python3 sdk/python/generate.py` and `npm --prefix
sdk/typescript run generate` update the generated types. The types of the Go SDK are written by
hand.

## Map

| Path | Content |
|---|---|
| `crates/kiln` | the command line program |
| `crates/kiln-vmm` | the VM: vCPUs, devices, snapshots, forks and the tests with Linux guests |
| `crates/kiln-*` | one concern each, such as `kiln-memory`, `kiln-block` or `kiln-vsock` |
| `crates/xtask` | the development tasks |
| `fuzz` | the fuzz targets |
| `sdk` | the SDKs for Go, Python and TypeScript; the Rust SDK is `crates/kiln-sdk` |
| `site` | the website, which publishes `docs`; a new guide or decision must be listed there |
| `guest` | the kernel and the root filesystem for tests |
| `lab` | the scripts of the tests, the VM for tests on a Mac, and the infrastructure of the maintainers |
| `docs/releases` | the release notes; add each change that users notice to `unreleased.md` |
| `docs/decisions` | the reasons for the design; search here before you change a design |
| `.lab`, `target` | outputs, which Git ignores |

## Rules that are easy to miss

- Every fix has a test that fails without it. If only a test with KVM can show the error, write it,
  check that it compiles with the `clippy` command above, and report that it did not run.
- Every value from a guest is untrusted. Use checked arithmetic, and return an error instead of
  panicking.
- A new system call or ioctl also needs an entry in `crates/kiln-confinement`. Without it, the
  kernel kills the process with signal 31.
- Field names of serialized state are the snapshot format. Never rename them, and never change the
  files in `crates/kiln-vmm/tests/snapshots`.
- A change of the API, the VM spec or an error code also changes `docs/openapi.json`, the
  documentation and the SDKs. The tests name the file that is out of date.
- A claim about performance needs a measurement. See [docs/BENCHMARKS.md](docs/BENCHMARKS.md).
