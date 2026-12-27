# 0076: The Python SDK

**Context.** The Python SDK should have models generated from the OpenAPI document, with a thin
layer on top. Most people who run AI agents' code in VMs write Python.

**Choice.** The `kiln` package in [sdk/python](../../sdk/python) provides what the Go SDK provides
([decision 0075](0075-the-go-sdk.md)), in idiomatic Python:

- **A custom generator, 200 lines long.** Existing generators emit either Pydantic models or an
  HTTP-over-TCP client that cannot pass open files. This one emits dataclasses, documented with the
  API's descriptions, and an enum for each enumerated value set and for the error codes. A test
  fails if the generated code is stale.
- **Standard library only,** because the package is used inside other people's environments.
- **`Agent.run` mirrors `subprocess.run`,** including its results and exceptions. A program that is
  missing from the guest raises `FileNotFoundError`, and one that runs too long raises
  `subprocess.TimeoutExpired`.
- **A timeout covers the whole request.** Slowly arriving bytes do not extend it, because a guest
  may have taken over the process that sends them. Response contents are checked against the models.
- **Unknown enum values are accepted.** A VM state reported by a newer Kiln is a `VmState` with a
  different value, not an error.
- **A `with` statement stops what it started:** a process with its VM, or a command.
- **No `async` functions.** Most calls take a few milliseconds, and `asyncio.to_thread` covers the
  rest. A second interface would double the code to keep correct.
- **Python 3.11 or newer.** Type checking targets that version.
- **The PyPI name is `kiln-vmm`,** because `kiln` there is a different project. Programs still
  `import kiln`.

**Bug found.** A fork child served its API on the socket that the client had created, and hung if
that socket was blocking, as Python sockets are. Kiln now sets the blocking mode itself, as it
already did for the other files passed to it.

**Tools.** `uv` installs the linter and the type checker at the versions pinned in `uv.lock`. Users
of the package do not need `uv`. The same lock file pins `openapi-spec-validator`, with which `cargo
xtask check` validates `docs/openapi.json` against OpenAPI 3.1. The clients are generated from that
document, and only Kiln's own generators had read it before.
