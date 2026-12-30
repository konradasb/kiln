# kiln-agent-protocol

Protocol between the host and the guest agent, over vsock.

**Used by** `kiln-agent`, `kiln-file-copy`, `kiln-sdk`, `kiln-command-line` · **Any operating
system** · **No `unsafe`**

## The problem

`kiln exec` runs a command in a guest, `kiln cp` copies files, and `kiln forward` connects to servers.
They need a program in the guest, the *guest agent* ([`kiln-agent`](../kiln-agent)), and a protocol
between the agent and the host.

The guest is untrusted, so its messages can be malicious. In the other direction, the agent runs
every command of the host as root, so no other program may take the place of the host. The protocol
should also be easy to implement: the Go, Python and TypeScript SDKs each have their own client.

## Background: vsock

*vsock* is a type of socket for connections between a VM and its host. It needs no network device
and no IP address. As with TCP, a port number selects the program. On Linux, only root can listen on
ports below 1024. The agent uses port 1023, so an unprivileged guest program cannot impersonate it.

## How it works

Each connection carries a single operation. Several commands at the same time use several
connections, and closing a connection cancels its operation.

```mermaid
sequenceDiagram
    participant H as Host
    participant A as Agent
    H->>A: request: run "wc -l"
    H->>A: input: "a\nb\n"
    H->>A: input: (empty, end of input)
    A->>H: output: "2\n"
    A->>H: ended: exit code 0
```

Every message has the same structure:

```text
┌────────┬─────────────────────────┬─────────────────────┐
│ kind   │ length                  │ content             │
│ 1 byte │ 4 bytes, little-endian  │ at most 64 KiB      │
└────────┴─────────────────────────┴─────────────────────┘
```

The content of input and output messages consists of raw bytes. All other messages contain JSON.
[docs/guest-agent.md](../../docs/guest-agent.md) is the specification, with all messages.

**Container images.** The crate also contains the configuration that `kiln run IMAGE` writes for the
agent as the init process of the guest, `/kiln.json` in the initramfs.

## How it fails

- **A message is too large:** the receiver checks the length before it allocates memory, and returns
  an error.
- **A message is unknown or invalid,** or not allowed in this direction: an error. The connection
  cannot be used any more.
- **The connection ends within a message:** an error. An end between two messages is a normal end.
- **The agent cannot perform an operation:** it sends a category, such as `not-found`, and a
  message. An older host treats a new category as `failed`.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 support vsock, but have no guest agent. Their users
write their own agent and protocol, or use SSH over a network.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the port of the agent |
| `frame.rs` | the structure of a message |
| `messages.rs` | the messages in both directions |
| `configuration.rs` | the configuration of a guest from a container image |

[`kiln-file-copy`](../kiln-file-copy) uses the messages for files, and checks the received names.

## Tests

```bash
cargo test -p kiln-agent-protocol
```

- The unit tests compare messages with their documented JSON.
- Property tests parse random bytes and truncated messages.
- The fuzz target `guest_agent` sends arbitrary messages to the host.

## Design decisions

- [0074](../../docs/decisions/0074-the-guest-agent.md): the agent, the protocol, and rejected
  alternatives such as SSH
- [0198](../../docs/decisions/0198-connections-to-tcp-ports-of-the-guest.md): connections to TCP ports
- [0225](../../docs/decisions/0225-clients-of-a-running-program.md): the clients of a running
  program
