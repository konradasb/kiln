# vsock

vsock connects programs in the guest with programs on the host, without a network. The guest uses
sockets of the family `AF_VSOCK`, and the host uses Unix sockets. The host needs no kernel module
and no privileges.

```toml
[vsock]
cid = 3                                    # the guest's address
socket = "vsock.sock"                      # for connections to the guest
host_ports = { 5000 = "/run/agent.sock" }  # for connections from the guest
```

## Configuration

The reference lists the [fields of the vsock device](vm.schema.json#vsock).

On the command line, `--vsock cid=3` adds the device. `socket` is in the VM's
[runtime directory](INTERFACE.md#files) if the spec does not name it. Only the user of the VM
process can connect to it.

[The guest agent](guest-agent.md) uses the same device. It also connects the host to [TCP servers in
the guest](guest-agent.md#tcp-ports-of-the-guest), which need no support for vsock.

## Connections to the guest

Connect to the device's Unix socket, send the port as one line, and read one line:

```text
host:  connect 1024\n
Kiln:  connected\n
```

After that, the connection carries only the data of the two programs. If the connection is refused,
the line has a reason, and the connection is closed:

| Response | Cause |
|---|---|
| `refused port-closed` | No program in the guest listens on the port |
| `refused invalid-request` | The first line is not `connect` and a port |
| `refused too-many-connections` | The device has 1024 connections already, a new connection has replaced this one before its request, or the process of the VM has [few free file descriptors](jail.md#restrictions) |

The SDKs do this in `connect_to_guest` (Rust, Python), `connectToGuest` (TypeScript) and `DialGuest`
(Go).

## Connections from the guest

The guest reaches the host at CID 2. **It can connect only to the ports in `host_ports`**, each of
which is the Unix socket of a program that listens there. Every other port is refused. The program
sees an ordinary connection, which carries only the guest's data.

## Connections over the API

The API offers the same connections, so that they also work [from another host](remote-access.md).
`GET /v1/vms/{vm}/vsock` with the headers `Connection: Upgrade` and `Upgrade: kiln-vsock` switches
the connection to the protocol above:

```text
client:  GET /v1/vms/web/vsock HTTP/1.1, Connection: Upgrade, Upgrade: kiln-vsock
Kiln:    HTTP/1.1 101 Switching Protocols
client:  connect 1024\n
Kiln:    connected\n
```

The client must wait for the response before it sends `connect`. A VM without a vsock device answers
with the error [`KILN-E0311`](errors.md#kiln-e0311). In the SDKs, the function is a method of the
client:

```python
program = client.connect_to_guest("web", 1024, timeout=5)
```

A connection from another host uses TLS, and cannot end only one of its directions. If the program
in the guest ends its output, for example with `shutdown(SHUT_WR)`, the whole connection ends, and
data that the client sends afterwards is lost. Use a protocol that marks the end of the data itself.

## Pause, snapshot and fork

Connections persist while a VM is paused, and in a VM that is snapshotted or forked and then
continues. In a restored VM and in the child of a fork they are closed. The guest is notified, and
reads its CID again, so each copy can have its own.

## Internals

| Crate | Content |
|---|---|
| [`kiln-vsock`](../crates/kiln-vsock/README.md) | the virtio-vsock device |

Decision records:

- [0016](decisions/0016-vsock-on-unix-sockets.md): Vsock over Unix sockets
- [0118](decisions/0118-vsock-over-the-api.md): vsock connections over the API
- [0263](decisions/0263-file-descriptors-for-guests.md): File descriptors for guests
