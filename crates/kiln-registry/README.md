# kiln-registry

Client for registries of container images, over HTTPS.

**Used by** `kiln-image-store`, `kiln-command-line` · **Runs on** Linux and macOS · **No `unsafe`**

## The problem

`kiln run alpine` must turn a name into files. The usual way is a library that needs an asynchronous
runtime, an HTTP library and a TLS library with its own list of certificates. Kiln has no such runtime
([0007](../../docs/decisions/0007-crates-and-dependencies.md)), and needs only three kinds of requests:
a token, a document and a layer.

This crate implements them with blocking sockets. It adds no third-party dependency: `rustls`, `httparse`
and `serde_json` are part of Kiln anyway. With the confined
processes and the command `kiln image pull`, it adds 153 KiB to the release program for x86-64.

A registry is untrusted. It may be compromised, and its name may contain a typing error. It must not be
able to change an image unnoticed, to obtain credentials for another registry, or to fill the memory.

## Background: the protocol of registries

- **The digest identifies everything.** An image is a tree of documents that refer to each other by the
  SHA-256 digest of their content. Only the first step, from a tag such as `latest` to a digest, depends
  on the registry.
- **An index lists one manifest per platform.** The manifest lists the configuration and the layers. All
  of these are at `/v2/REPOSITORY/manifests/…` and `/v2/REPOSITORY/blobs/…`.
- **Even public images need a token.** The first response has the status 401, and names a token server.
  Without a password, this server issues a token that is valid for some minutes and for one repository.
- **Layers are elsewhere.** Most registries redirect the request for a layer to a storage service. The
  URL there contains a signature, and expires too.

## How it works

```mermaid
sequenceDiagram
    participant K as kiln
    participant R as registry
    participant T as token server
    participant S as storage service
    K->>R: manifest for a tag
    R-->>K: 401, address of the token server
    K->>T: user name and password, if there are any
    T-->>K: token
    K->>R: manifest, with the token
    R-->>K: index, manifest, configuration
    loop each layer, three at a time
        K->>R: layer, with the token
        R-->>K: 307, address of the layer
        K->>S: layer, without the token
        S-->>K: content
    end
```

| Item | Purpose |
|---|---|
| `Credentials::of_user` | Reads the credentials from the configuration of Docker or Podman, or from a credential helper |
| `Registry::find_image` | Returns the manifest and the configuration for a name |
| `Registry::download_layers` | Writes the layers to open files |

The last two run in a process without access to files
([`kiln-image-store`](../kiln-image-store/README.md)). The first one starts programs, and so runs before.

**Names.** `alpine` means `docker.io/library/alpine:latest`, whose server is `registry-1.docker.io`.

**Digests.** Each document and each layer is compared with its digest before it is used. If the name
contains a digest, this also applies to the first document. The conversion verifies the layers again.

**Interrupted downloads.** The next attempt requests only the missing part of a layer. After five
attempts in a row without a new byte, the download fails. The waits between them are 0.5, 1, 2 and 4
seconds. If the first connection of a command fails, it is not repeated, because the name or the network
is probably wrong.

A file for a layer can already contain the start of the layer from an earlier command. The client reads
this part again for the digest, and requests the rest. If the digest of the whole layer is then wrong, the
client downloads the layer once more from its start.

**Credentials.**

- The first file with credentials for the image counts: that of Docker, and then those of Podman. An
  entry of Podman can be for some images of a registry only, such as `quay.io/team`.
- They are sent only to the registry, and to the token server that it names. A redirection to another
  host, another port or another protocol loses them, also if it later leads back.
- `Debug` does not print them.
- A broken configuration or helper is not an error for a public image. If the registry denies access, the
  message mentions it.

**TLS.** All connections use TLS 1.3 and the certificate authorities of the host
([`kiln-tls`](../kiln-tls/README.md)). There are two exceptions:

- a registry on a loopback address, such as `localhost:5000`;
- a registry for which the user has specified `--plain-http`.

The authorities in `/etc/docker/certs.d/REGISTRY` and `/etc/containers/certs.d/REGISTRY` are trusted in
addition, for the images of this registry only.

A server with TLS can never redirect the client to one without.

**Proxies.** `HTTPS_PROXY` and `NO_PROXY` have the meaning that they have for curl. The client sends
`CONNECT` to the proxy, and then performs the TLS handshake with the registry through this tunnel. The
proxy sees the name of the registry, but neither the credentials nor the content.

**Limits.**

| Limit | Value |
|---|---|
| Head of a response | 64 KiB |
| Index, manifest or configuration | 4 MiB |
| Indexes before a manifest | 4 |
| Response of a token server | 1 MiB |
| Layer | the size in the manifest |
| Redirections in a row | 10 |
| Time for a connection to one address | 10 s |
| Time without a byte | 30 s |

## How it fails

| Error | Cause |
|---|---|
| `NotFound` | The registry has no such image |
| `AccessDenied` | The registry requires other credentials, or hides that the image does not exist |
| `RateLimit` | The user or the address has pulled too many images |
| `Platform` | The image does not support the architecture |
| `NotReachable` | No connection, no trusted certificate, or five interruptions in a row |
| `WrongDigest` | The content is not what the name or the manifest specifies |
| `Response` | The server does not follow the protocol |
| `Image` | A document is invalid |
| `Storage` | A layer cannot be written |

**Known limits.**

- SOCKS proxies, and proxies that expect TLS themselves, are not supported.
- Registries that require a certificate of the client are not supported.
- A registry on a loopback address cannot use TLS.

## Compared with Firecracker and Cloud Hypervisor

Neither downloads images. Their users convert images with other programs, or use containerd with a
snapshotter.

## Code map

| File | Contents |
|---|---|
| `registry.rs` | `Registry`: the way from a name to the documents, and the meaning of a status |
| `download.rs` | the parallel download of layers, and its continuation |
| `token.rs`, `challenge.rs`, `authorization.rs` | the authentication |
| `credentials.rs`, `credentials/`, `base64.rs` | the credentials of the user |
| `authorities.rs` | the certificate authorities for one registry |
| `http_client.rs`, `response.rs` | HTTP/1.1: a request, and a response with its body |
| `redirection.rs`, `url.rs` | redirections, and the servers that they may lead to |
| `connection.rs`, `proxy.rs` | TCP, TLS and tunnels through a proxy |
| `retry.rs`, `error.rs` | the repetition of requests, and errors |
| `verification.rs`, `verification/` | a registry in the test process, only for tests |

## Tests

```bash
cargo test -p kiln-registry
```

- `tests/` runs the client against a registry in the test process, which refuses tokens, redirects,
  interrupts transfers and damages content. No test needs the internet.
- The fuzz target `registry` passes arbitrary responses through all parsers.
- `crates/kiln/tests/container_images/pulls.rs` runs `kiln image pull`.

## Design decisions

- [0200](../../docs/decisions/0200-oci-images.md): images as ext4 disks, and the client for registries
- [0241](../../docs/decisions/0241-continued-image-downloads.md): downloads that a later command
  continues
- [0007](../../docs/decisions/0007-crates-and-dependencies.md): no asynchronous runtime
