# 0046: A separate process for the network API

**Context.** Clients on other hosts need the API over TCP with mutual TLS. Firecracker serves its
API only on a Unix socket, and Cloud Hypervisor on a Unix socket and D-Bus.

**Choice.**

- **`kiln expose` is a gateway in a separate process.** It terminates TLS and forwards bytes to the
  VM's socket. If the VM process did this, a guest that compromised the process could read the
  private key, and unknown network peers would talk to a parser that sits next to guest memory. The
  VM process stays unchanged and needs no additional system calls.
- **It forwards bytes without parsing them**, so events, the console and all future features work
  with no change to the gateway.
- **It has its own syscall filter and path rules.** It cannot open any file, and the only
  connections it can make are to Unix sockets.
- **A client gets no connection to the VM until its certificate has been verified.** A client that
  has not yet presented a certificate has ten seconds to do so, and is dropped first when there are
  too many clients.
- **TLS 1.3 only, with no session resumption**, so the certificate is verified every time.
- **It exits with the VM process.** It detects that exit through a connection that it holds open.
  Its clients then have ten seconds to read the VM's final output.
- **`rustls` with `ring`.** `rustls` is a TLS implementation in Rust with few dependencies. It does
  no I/O itself, so a single thread using `poll` serves all clients, as in the API server.

**The cost of `ring`.** `ring` contains C and assembly, so a build needs `clang` and an archiver for
ELF files, but still no C library: `.cargo/config.toml` shows how. The alternatives:

- `aws-lc-rs` contains much more C, which needs the headers of a C library for the target.
- `graviola` requires AVX2 and ADX, which the lab host does not have.
- The RustCrypto provider states that it is not for production use.

**Known limit.** `ring` has no post-quantum key exchange, and `rustls` advises against using it for
that reason. Anyone who records a connection today could decrypt it once a suitable quantum computer
exists. Kiln will switch when `ring` supports ML-KEM or `aws-lc-rs` can be built here. The switch
changes one function.

**Open.** The binary is 0.9 MB larger. Linux maps 0.4 MiB
of that into every VM process, although the code never runs there.
