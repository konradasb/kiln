# kiln-tls

TLS configuration for the API over TCP and for public servers.

**Used by** `kiln-tls-gateway` (the host end of the API), `kiln-sdk` (the client end) and
`kiln-registry` (public servers) · **No `unsafe`**

## The problem

The API of a VM can read and write every host file that Kiln can, because a spec names files. Over a
network, both ends must therefore prove their identity, and a weaker setting on one end weakens
both. Three PEM files on each end must become a TLS configuration that:

- accepts TLS 1.3 only;
- requires a certificate from the peer, and trusts one authority only;
- verifies the certificate for each connection, because a resumed session would skip that.

The gateway and the SDK are different programs, often of different versions. With one crate for
both, the algorithms are chosen in one function.

A registry of container images is a public server instead: it has a certificate of an authority that
the host trusts, and identifies its clients in another way. The same applies to a gateway that
identifies the clients of its VMs by access tokens.

## Background: mutual TLS

In ordinary TLS, as on the web, only the server has a certificate. In **mutual TLS**, the client
presents one too. A **certificate authority** (CA) signs both, and each end checks the signature of
the other's certificate. Whoever has the CA's key can admit clients, so that key belongs on neither
host.

In TLS 1.3, the client finishes the handshake before the server has checked the client's
certificate. A refused client therefore learns of the refusal from its first read, not from the
handshake.

## How it works

| Item | Purpose |
|---|---|
| `HostCredentials::server_config` | Reads the PEM files of a host, for `kiln expose` |
| `ClientCredentials::client_config` | Reads the PEM files of a client, for the SDK |
| `certificate_bundle` | Finds the certificate authorities that the host trusts |
| `public_client_config` | Reads them and additional ones, for connections to public servers |
| `set_tcp_options` | Enables keepalive probes, and disables Nagle's algorithm |
| `TestAuthority` | Creates certificates for tests, with the feature `test-authority` |

```mermaid
flowchart LR
    CA[(authority)] -. signs .-> C[client.pem]
    CA -. signs .-> H[host.pem]
    C --> CC[ClientCredentials] --> S[kiln-sdk]
    H --> HC[HostCredentials] --> G[kiln-tls-gateway]
    S <-- "TLS 1.3 over TCP" --> G
```

**Public servers.** Each Linux distribution stores the certificates of the trusted authorities in one
file, at one of several paths. The environment variable `SSL_CERT_FILE` selects another file, as for
OpenSSL. Certificates in the program would need a new release of Kiln for each change, and would not
include the authority of a company. Connections to public servers also use TLS 1.3 only.

The crate does no network I/O. The gateway serves many clients on one thread, and the SDK waits for
one connection with a deadline, so each drives `rustls` in its own way.

**Keepalive.** A stream of events can be idle for hours. Without probes, neither end would notice
that the other host has lost its power. The kernel sends the first probe after 1 minute, and closes
the connection after 6 unanswered probes at intervals of 10 seconds.

## How it fails

`CredentialsError` names the file and the cause:

| Error | Cause |
|---|---|
| `NotRead` | A file is missing, or contains no certificate or key |
| `Unusable` | The key does not belong to the certificate, or its algorithm is not supported |
| `UnusableAuthority` | The certificate of an authority is invalid |

An expired or foreign certificate of the peer is not among them. The handshake reports it.

**Known limit.** `ring` has no post-quantum key exchange
([decision 0046](../../docs/decisions/0046-the-api-over-a-network.md)).

## Comparison

| | Firecracker | Cloud Hypervisor | Kiln |
|---|---|---|---|
| API over a network | no, a Unix socket only | no, a Unix socket or D-Bus | TCP with mutual TLS |

## Files, tests and decisions

- `credentials.rs`: the PEM files and the configurations of both ends
- `public_servers.rs`: the authorities of the host, and the configuration for public servers
- `tcp_options.rs`: the TCP options
- `test_authority.rs`: certificates for tests

The unit tests complete handshakes in memory, including some with certificates of another authority.
They also run the commands of the [guide](../../docs/remote-access.md#certificates), and check these
certificates and those of `TestAuthority` against RFC 5280 with `openssl verify -x509_strict`, if the
host has OpenSSL 3 or later. `rustls` does not enforce all of these rules.

The tests of `kiln-tls-gateway`, `kiln-sdk` and `crates/kiln/tests/expose.rs` use real connections.

- [0046: A separate process for the network API](../../docs/decisions/0046-the-api-over-a-network.md)
- [0200: OCI images as root disks](../../docs/decisions/0200-oci-images.md), for public servers
- [0109: Remote clients in the Rust SDK](../../docs/decisions/0109-remote-clients-in-the-rust-sdk.md)
