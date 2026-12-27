# 0075: The Go SDK

**Context.** The projects that are due to move to Kiln are written in Go. Firecracker's Go SDK is a
separate project, built from generated types that are exposed in its public API. Cloud Hypervisor
has no Go SDK.

**Choice.** The `kiln` package in [sdk/go](../../sdk/go), a module in this repository, provides the
same functionality as the Rust SDK ([decision 0026](0026-the-rust-sdk.md)), in idiomatic Go:

- **Hand-written and checked against the documents.** Generated types would need a second layer to
  hide them, as long as the types themselves. A test compares this package's fields, words, codes
  and features with `docs/openapi.json`, `docs/errors.md` and `docs/INTERFACE.md`. A field added
  only in Rust therefore fails `cargo xtask check`.
- **Standard library only.** The SDK adds no dependencies to a program that starts VMs.
- **Every blocking function takes a context** and returns the context's cancellation cause.
- **Error codes are Go errors.** `errors.Is(err, kiln.ErrVMNotFound)` works, and `errors.As` with an
  `*Error` gives the detail and the fix. Where applicable, refusals from the guest agent are
  `fs.ErrNotExist` and `fs.ErrPermission`.
- **Guest commands work like `os/exec`.** `Cmd` has the same fields and functions, and the functions
  that start a command take a context.
- **Functional options where most callers need none:** snapshots, restores and forks. A spec is a
  struct, because it is a document that people also write as TOML. `Paused`, an option valid for
  both restore and fork, is a single function. Passing an option to an operation that does not
  support it is a compile error.
- **`Launch` takes an `*exec.Cmd`,** so the caller controls the rest of the process configuration.
- **`Fork` creates the resources that clones need:** sockets, overlays and open tap devices, under
  the names that `kiln fork` would choose. It removes any that end up unused.
- **Files copied from a guest are created through `os.Root`,** so no link can escape the destination
  of the copy. This requires Go 1.25.

**Out of scope.** Kiln-managed networks for clones, which require the packet rules of `kiln fork`.
The library for memory servers followed later.

**Tests.** Unit tests use a fake Kiln and a fake agent, including a malicious agent. The tests in
`internal/labtests` run a real Kiln with real guests, wherever `cargo xtask lab test` or the KVM
workflow does.
