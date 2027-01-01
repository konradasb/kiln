# Remote access to a VM

A VM's API is served on a Unix socket, which only the user running the VM process can access.
`kiln expose` makes the API available to other hosts over TCP. Connections are encrypted, and only
clients with a certificate are accepted:

```console
$ kiln expose web --listen 10.0.0.2:7443 \
    --certificate host.pem --key host.key --client-authority clients.pem
10.0.0.2:7443
```

The command runs until the VM process exits, and any service manager can supervise it. For a VM
started by `kiln serve` or `kiln jail`, pass `--socket` instead of a name. The whole API is
available, including events, the console, connections to programs in the guest, and VM creation.

**A client certificate grants full access.** A spec names files, so any certificate holder can use
every host file that Kiln can. If the guest runs the [agent](guest-agent.md), the holder can also
run commands as root in the guest. Use a certificate authority (CA) that is dedicated to this
purpose and signs for nobody else.

`kiln expose` serves one VM, and identifies its clients only by certificates. If you operate a
gateway in front of many VMs, the clients can use [access tokens](#access-tokens) and one address
instead.

## Certificates

A private CA consists of a key and a certificate. The following commands create a CA, a host
certificate for the address that clients connect to, and a client certificate:

```sh
create_key() {
  openssl req -new -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
    -pkeyopt ec_param_enc:named_curve -nodes -subj "/CN=$2" -keyout "$1.key" -out "$1.csr"
}

create_key authority "Kiln clients"
printf '%s\n' basicConstraints=critical,CA:TRUE keyUsage=critical,keyCertSign \
  subjectKeyIdentifier=hash >authority.ext
openssl x509 -req -sha256 -in authority.csr -signkey authority.key -days 3650 \
  -extfile authority.ext -out clients.pem

create_key host host
printf '%s\n' basicConstraints=critical,CA:FALSE keyUsage=critical,digitalSignature \
  extendedKeyUsage=serverAuth authorityKeyIdentifier=keyid \
  subjectAltName=IP:10.0.0.2 >host.ext
openssl x509 -req -sha256 -in host.csr -CA clients.pem -CAkey authority.key -CAcreateserial \
  -days 365 -extfile host.ext -out host.pem

create_key client laptop
printf '%s\n' basicConstraints=critical,CA:FALSE keyUsage=critical,digitalSignature \
  extendedKeyUsage=clientAuth authorityKeyIdentifier=keyid >client.ext
openssl x509 -req -sha256 -in client.csr -CA clients.pem -CAkey authority.key -CAcreateserial \
  -days 365 -extfile client.ext -out client.pem
```

The `.ext` files contain the extensions that RFC 5280 requires, and limit each certificate to its
purpose. Kiln and its SDKs also accept certificates without these extensions. Some other clients do
not, such as `ssl.create_default_context` in Python 3.13 and later. To add the extensions to
existing certificates, create a new CA with these commands.

Keep `authority.key` off both the host and the client. The host needs `host.pem`, `host.key` and
`clients.pem`. The client needs `client.pem`, `client.key` and `clients.pem`.

`kiln expose` reads its files at startup. Restart it after they change. The VM can keep running.

## Commands

A `kiln` command takes the URL of a remote VM in place of its name:

```sh
mkdir -p ~/.config/kiln/credentials
cp client.pem client.key ~/.config/kiln/credentials
cp clients.pem ~/.config/kiln/credentials/authority.pem

kiln inspect https://10.0.0.2:7443
kiln console https://10.0.0.2:7443
kiln exec https://10.0.0.2:7443 -- uname -r
kiln cp site https://10.0.0.2:7443:/srv
kiln forward https://10.0.0.2:7443 8080:80
kiln snapshot create https://10.0.0.2:7443 web.snapshot
kiln stop https://10.0.0.2:7443
```

The directory contains the client's certificate, its key, and the certificate of the authority that
signed the host's certificate. `KILN_CREDENTIALS` selects another directory.

- `snapshot create` and `dump` store their files on the client's host.
- `debug` connects a debugger on the client's host: `target remote | kiln debug
  https://10.0.0.2:7443` in GDB.
- `rm` ends the VM and its process. If it is a background VM, its logs stay on the other host until
  `kiln rm --stopped` runs there.
- `logs`, `fork`, `device add`, `disk merge --vm`, `migrate` and `snapshot record` work only on the
  host of the VM. The destination of [`migrate`](migration.md) can be a URL.

The same commands work on a Mac with Apple Silicon. Each release contains the program for macOS,
which can also run [VMs on the Mac itself](macos.md):

```console
$ releases=https://github.com/konradasb/kiln/releases/latest/download
$ curl -fsSL $releases/kiln-macos-aarch64.tar.gz | tar -xz
$ ./kiln/kiln inspect https://10.0.0.2:7443
```

## HTTP clients and the SDKs

```sh
curl --cert client.pem --key client.key --cacert clients.pem https://10.0.0.2:7443/v1/vms
```

Any client that supports HTTP/1.1 and TLS 1.3 works. In the Rust SDK, enable the feature `tls`, and
use `Client::remote`:

```rust
use std::path::Path;

use kiln_sdk::{Client, ClientCredentials, SnapshotOptions};

let credentials = ClientCredentials {
    certificate: "client.pem".into(),
    key: "client.key".into(),
    host_authority: "clients.pem".into(),
};
let client = Client::remote("10.0.0.2:7443", &credentials)?;
let mut console = client.console("web")?;
let agent = client.guest_agent("web");
client.create_snapshot("web", Path::new("web.snapshot"), &SnapshotOptions::default())?;
```

`create_snapshot` stores the snapshot on the client's host. The other SDKs have the same function,
and depend only on the standard library of their language:

```go
client, err := kiln.NewRemoteClient("10.0.0.2:7443", kiln.Credentials{
	Certificate: "client.pem", Key: "client.key", HostAuthority: "clients.pem",
})
```

```python
client = kiln.Client.remote("10.0.0.2:7443", kiln.Credentials(
    certificate="client.pem", key="client.key", host_authority="clients.pem",
))
```

```ts
const client = await Client.remote("10.0.0.2:7443", {
  certificate: "client.pem", key: "client.key", hostAuthority: "clients.pem",
});
```

`connect_to_guest` of the client connects to any [vsock port](vsock.md#connections-over-the-api) of
the guest. The agent runs commands, copies files and connects to TCP servers. The Go functions are
`DialGuest` and `Agent`.

A request that sends open files, such as one for a fork, is not possible over TCP. To save a VM
with `curl`, request the snapshot as a [stream](snapshots.md#api) in the response, and store it
as a snapshot directory:

```sh
curl --fail --cert client.pem --key client.key --cacert clients.pem \
  --data-binary '{ "stream": {} }' https://10.0.0.2:7443/v1/vms/web/snapshots |
  kiln snapshot receive web.snapshot
```

`kiln snapshot receive` fails if the stream is incomplete, for example because the connection was
lost.

## Access tokens

A platform with many VMs can place a gateway of its own in front of them, which identifies its users
by access tokens. Kiln does not include such a gateway, but the commands and the SDKs are clients of
one: they accept a URL with a path, and send a token with each request.

In a command, the URL of a VM is that of the VM in the API:

```sh
kiln inspect https://gateway.example/team/v1/vms/web
kiln exec https://gateway.example/team/v1/vms/web -- uname -r
kiln cp site https://gateway.example/team/v1/vms/web:/srv
```

Without `/v1/vms/NAME`, the URL refers to the only VM at this path. If there are several VMs, the
command fails.

The commands read the token from a file in the directory of the [credentials](#commands). Its
subdirectory has the name of the host in the URL, in lower case, followed by the port unless it is
443. A command therefore cannot send a token to another host:

```sh
directory=~/.config/kiln/credentials/gateway.example
mkdir -p $directory
(umask 077 && cat >$directory/token)  # paste the token, then press Ctrl-D
```

The certificate of the gateway must be signed by an authority that the operating system trusts. For
any other authority, store its certificate as `authority.pem` beside the token. If there is no token
for a host, the commands use the client certificate, also for a URL with a path.

The SDKs accept the same URLs, without `/v1/vms/NAME`:

```rust
use std::fs;

use kiln_sdk::{Client, TokenCredentials};

let credentials = TokenCredentials {
    token: fs::read_to_string("/run/secrets/kiln-token")?,
    host_authority: None,
};
let client = Client::remote_with_token("https://gateway.example/team", &credentials)?;
```

```go
client, err := kiln.NewRemoteClientWithToken("https://gateway.example/team",
	kiln.TokenCredentials{Token: token})
```

```python
client = kiln.Client.remote("https://gateway.example/team", kiln.TokenCredentials(token=token))
```

```ts
const client = await Client.remote("https://gateway.example/team", { token });
```

A client protects its token as follows:

- It sends the token only to the host in the URL, over TLS 1.3, after it has verified the
  certificate of the host. It accepts no `http://` URL, not even for `localhost`.
- It follows no redirection, and uses no proxy.
- Its errors do not contain the token, nor does the text that a program prints for a client. A URL
  with a user name, a query or a fragment is refused, because it could contain a secret.
- After the HTTP status 401, a request fails with [`KILN-E1005`](errors.md#kiln-e1005). A client
  keeps its token, so create another client for a new token.

### Requirements for a gateway

A gateway is an HTTP/1.1 server with TLS 1.3. For each request, it has to:

- verify the token in the header `Authorization: Bearer TOKEN`, and answer with the status 401 if
  the token is not valid;
- check that the user may access the VM at this path. A user that passes this check has **full
  access** to the API of the VM, like the holder of a client certificate;
- remove the path before `/v1` and the header `Authorization`, and forward the request to the API
  socket or the `kiln expose` of the VM;
- forward connections that [switch to another protocol](errors.md#kiln-e0705) with the status 101,
  in both directions and without a time limit for idle connections. If one direction ends, the other
  one can continue;
- forward streams, such as snapshots and events, without storing them first. The gateway can send a
  response in chunks.

If the gateway cannot reach a VM, it can answer with any error status. Without a
[document](api.md#errors) that describes the error, the client reports only the status.

## Limits

- The guest cannot connect to programs on the client's host. `host_ports` refers to sockets on the
  host of the VM.
- With TLS 1.3, a client whose certificate is refused learns that from the response to its first
  request, and not when it connects.
- A client has ten seconds to present its certificate. Up to 64 clients can do so at once, and a new
  one replaces the oldest of them.
- Up to 320 clients can be connected to the VM. Each command, each stream, such as a console, and
  each connection of `kiln forward` counts as one. 64 of these places are for clients that have been
  connected for less than ten seconds, so that a short request, such as that of `kiln stop`, gets
  through even if there are many streams. If more than 256 clients stay connected and all places are
  occupied, a new client replaces the one that has transferred no data for the longest time. A
  client that has accepted no data for ten seconds can also be replaced. If the limit of open files
  of `kiln expose` is below 736, these numbers are lower.
- Certificate revocation lists are not supported. Issue short-lived certificates, or create a new
  CA.
- Connections have forward secrecy: an attacker who records a connection and later steals a key
  cannot decrypt either side of it. There is no such protection against a future quantum computer
  yet.

## Internals

| Crate | Content |
|---|---|
| [`kiln-tls-gateway`](../crates/kiln-tls-gateway/README.md) | the gateway from TCP to the API socket |
| [`kiln-tls`](../crates/kiln-tls/README.md) | certificates and the TLS configuration |

Decision records:

- [0046](decisions/0046-the-api-over-a-network.md): A separate process for the network API
- [0109](decisions/0109-remote-clients-in-the-rust-sdk.md): Remote clients in the Rust SDK
- [0110](decisions/0110-url-of-a-remote-vm-in-commands.md): URL of a remote VM in commands
- [0111](decisions/0111-remote-clients-in-the-other-sdks.md): Remote clients in the Go, Python and
  TypeScript SDKs
- [0226](decisions/0226-access-tokens-for-remote-clients.md): Access tokens for remote clients
- [0285](decisions/0285-reserved-places-in-the-gateway.md): Reserved places in the gateway
