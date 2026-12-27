# 0024: The API server

**Context.** `kiln serve` exposes an HTTP and JSON API on a Unix socket. Firecracker and Cloud
Hypervisor both run the `micro_http` crate, which is not on crates.io, in a dedicated thread, and
maintain an OpenAPI file by hand.

**Choice.**

- **The control thread serves the API itself** and never blocks on a client. This saves a thread and
  removes message passing between the API and the machine that it modifies. An action takes
  milliseconds. Longer operations, such as a snapshot, will run their slow part in a separate
  thread.
- **A small in-house HTTP implementation on top of `httparse`**, which has no dependencies and is
  fuzzed by its authors. It accepts a request head of up to 16 KiB, a body of up to 1 MiB and at
  most 64 connections. It rejects features that the API does not need: chunked bodies, query
  strings, and duplicate `Content-Length` headers with different values.
- **A single table defines every route.** The server matches requests against it, and the OpenAPI
  3.1 document is generated from it and from the Rust types. `docs/openapi.json` is a checked-in
  copy that a test compares against the generated document.
- **Client-facing documents are types in `kiln-api`**, separate from those in `kiln-vmm`, so the API
  stays stable when the machine changes. The crate has no Linux-specific code, so the SDK can use
  its types on any platform.
- **Only the user that Kiln runs as can access the socket.** The socket is created under a temporary
  name and then linked to its final path, so it is already accepting connections and has the correct
  permissions when it appears. A stale socket left by a killed process is replaced. Any other file
  at that path is left untouched.
- **Once the VM is created, the thread's seccomp filter is permanent.** The thread can no longer
  open anything, so a process never hosts a second VM, even after the first one is deleted. Deleting
  the VM terminates the process.
- A stopped VM persists until it is deleted, so that a client can read why it stopped.

**Open.** Metrics follow later. The console, events and version are covered in
decisions [0033](0033-clients-of-a-console.md), [0040](0040-events-of-a-vm.md) and
[0041](0041-version-and-features.md).
