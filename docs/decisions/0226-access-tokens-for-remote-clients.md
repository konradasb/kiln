# 0226: Access tokens for remote clients

**Context.** The clients of a remote VM use mutual TLS with one `kiln expose` per VM
([0046](0046-the-api-over-a-network.md), [0109](0109-remote-clients-in-the-rust-sdk.md),
[0110](0110-url-of-a-remote-vm-in-commands.md), [0111](0111-remote-clients-in-the-other-sdks.md)). A
platform with many VMs and users has a gateway instead: one address for all VMs, access tokens for
the users, and a certificate of a public authority. Such a gateway can serve the API of Kiln
unchanged, but no client of Kiln could use it.

**Choice.** The four SDKs and the commands accept a URL with a path, and a bearer token (RFC 6750).

- **The path in the URL precedes that of the API.** The client of `https://gateway.example/team`
  requests `/team/v1/vms`. A gateway can thus serve several VMs under one path, or have a path for
  each VM process. The API itself does not change.
- **The server of Kiln checks no tokens.** Users, tokens and permissions belong to the platform.
  `kiln expose` still accepts only client certificates.
- **A token is a separate type of credentials**, `TokenCredentials`, so that a client has either a
  token or a certificate. By default, it trusts the authorities of the operating system. The
  reason against them in 0109 does not apply to a gateway with a public name. A file with
  authorities replaces them.
- **In a command, the URL of a VM is that of its resource**, as in
  `https://gateway.example/team/v1/vms/web`. A URL without a name is still sufficient for a single
  VM. With several VMs, the command fails, and does not choose one.
- **The commands read the token from `HOST/token`** in the directory of the credentials. Other users
  can see the arguments of a process, and child processes inherit its environment. A directory per
  host binds the token to this host, so a mistyped URL does not disclose it.
- **The path of a URL contains only letters, digits and `-._~`**, and neither `.` nor `..` as a
  segment. Servers and proxies interpret other characters differently.
- **The status 401 has an error of its own**, `KILN-E1005`, without the text of the response, which
  could repeat the token. Any other error without a document of Kiln is reported by its status.
- **The token is hidden wherever a program prints a client**: `Debug` in Rust, all verbs of `fmt` in
  Go, `repr` in Python and `util.inspect` in Node.js. Therefore `streamSnapshot` in TypeScript no
  longer returns the response of a remote VM itself, which refers to its request.
- **The Rust SDK reads chunked responses**, because a proxy may change the framing. The HTTP
  libraries of the other languages did so already.

**Rejected.**

- *`http://` URLs for loopback addresses.* They would make tests of a gateway easier, but each
  client would need a second transport and a rule for safe hosts. A test can create a certificate.
- *An environment variable with the token.* It would apply to every host.
- *A function that returns the current token.* Tokens that expire would not need a new client.
  However, creating a client is cheap, because it opens no connection.
- *Redirections.* The API of Kiln has none, and each client would have to decide whether the new
  address may receive the token.

**Known limits.**

- Requests with open files, such as forks, remain impossible for remote VMs.
- A client opens a new connection for each request, so a TLS handshake precedes each of them.
