# 0101: The TypeScript SDK

**Context.** The TypeScript SDK should be generated from the OpenAPI
document, with a thin layer on top. Many agent frameworks and code sandboxes are written in
TypeScript, and run on Node.js.

Snapshots and forks need open files, which a client sends to the VM process as `SCM_RIGHTS` messages
([decision 0093](0093-file-descriptors-in-place-of-paths.md)). Node.js has no means to send them.

**Choice.** The package in [sdk/typescript](../../sdk/typescript) provides what the Go and Python
SDKs provide ([0075](0075-the-go-sdk.md), [0076](0076-the-python-sdk.md)).

- **`kiln relay` sends the files.** This new command connects its standard input and output to the
  API socket, and sends open files with the first bytes. The SDK starts it only for requests with
  files. All other requests go directly to the socket. The command also serves other languages
  without `SCM_RIGHTS`.
- **No dependencies at run time.** The development tools are pinned by `package-lock.json`, and
  their installation scripts never run.
- **A custom generator, 340 lines long.** It emits interfaces with the descriptions of the API, a
  union of string literals for each enumeration, and a union of objects for events. A test fails if
  the generated code is stale.
- **Received documents are checked at run time.** The types of TypeScript do not exist then, and a
  guest may have taken over the process that sends the documents. The generator also emits a table
  of the expected fields for this. Unknown fields and unknown enumeration values are accepted.
- **Documents keep the field names of the API,** such as `read_only`. A spec file in JSON is thus
  valid as a `VmSpec`, and nothing has to be converted. Options and methods are in camel case.
- **`AbortSignal` ends calls,** as in the standard library of Node.js. After an abort, a fork has no
  children, and their files are removed.
- **`await using` ends processes and commands.** Node.js 22 needs a compiler for this syntax, so the
  examples use `try` and `finally`.
- **Node.js 22.2 or later** ([0111](0111-remote-clients-in-the-other-sdks.md))**.** The lab tests
  run with version 22, and passed once with version 26. The unit tests passed with 22, 24 and 26.
- **The npm name is `kiln-vmm`,** as on PyPI, because `kiln` belongs to another project.

**Bug found.** The guest agent closed a connection right after its last message. If the host was
still sending input, its next write failed with `EPIPE`. Node.js then discards the data that it has
not read yet, so the exit status of the command was lost. The agent now discards further input until
the host closes the connection, for up to 10 s. A guest with an older agent still has
this problem with the TypeScript SDK if a command ends without reading all of its input.

**Rejected.**

- *A native addon* for `SCM_RIGHTS`. It would need a compiler or a binary for each platform and
  Node.js version, and it would load native code into the process of the user.
- *High-level commands,* such as `kiln fork --socket`, for the operations with files. Each would
  need its own flags for what the API already describes.
- *A path for each file* instead of an open file. The process of a jailed VM can open nothing.
- *An existing generator.* The types are the small part of the work. Requests with open files over a
  Unix socket and the checks at run time would still have to be written.

**Known limits.**

- A request with files takes longer by the start of the command.
- Bun and Deno are not tested.
