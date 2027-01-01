# The guest agent

`kiln-agent` is a small program that runs inside a guest. It lets the host run commands in the
guest, copy files to and from it, and connect to its servers, without a network, password or key:

```console
$ kiln run --detach --name web --vsock cid=3 --kernel vmlinux --disk rootfs.ext4
web
$ kiln exec web -- uname -r
6.18.53
$ kiln cp site web:/srv
$ kiln exec web -- sh
/ #
```

The rest of Kiln works without the agent. A VM from a [container
image](oci-images.md) needs no installation: Kiln starts the agent there as
the init process.

## Guest installation

The packages `kiln-agent-ARCH.deb` and `kiln-agent-ARCH.rpm` of each
[release](https://github.com/konradasb/kiln/releases) contain the agent and a systemd unit. Install
one of them while you build the guest image, and the agent starts with the guest. No running systemd
is needed for the installation:

```dockerfile
FROM debian:13
COPY kiln-agent-*.deb /tmp/
RUN apt-get update && apt-get install --yes systemd-sysv /tmp/kiln-agent-*.deb
```

For other guests, the agent is a single static binary, `kiln-agent`, which is also in
`kiln-ARCH.tar.gz`. Add it to the guest image and have the guest start it as root once `/proc` is
mounted. This is the unit of the packages:

```ini
[Unit]
Description=Kiln guest agent
ConditionVirtualization=vm

[Service]
ExecStart=/usr/sbin/kiln-agent
Restart=always

[Install]
WantedBy=multi-user.target
```

Requirements:

- The VM needs a vsock device, which `--vsock cid=3` adds.
- The guest kernel must be version 5.3 or later and have a vsock driver (`CONFIG_VIRTIO_VSOCKETS`).
- The driver can be a module. The agent loads it, so the unit needs no dependency on the device.
- Terminals need `/dev/pts`.

## Command execution

- **A command is a program and its arguments.** For pipes, variables or `*`, invoke a shell:
  `kiln exec web -- sh -c 'ls /srv | wc -l'`.
- **The environment is minimal:** `PATH`, `HOME`, `USER`, `LOGNAME`, any variables added with
  `--env`, and `TERM` if the command has a terminal. The command starts in its user's home
  directory, or in `/` if there is none. In a VM from a container image, it also has the environment of
  the main program.
- **A command is terminated along with its client.** If `kiln exec` is terminated, all processes of
  the command receive `SIGTERM`, then `SIGKILL` if they are still running five seconds later. A
  process that has created its own session keeps running.
- **A command ends when its first process exits.** Any later output from processes it leaves behind
  is lost.
- **Connections do not survive a restore or fork,** so commands started by `kiln exec` are
  terminated in the restored VM or clone. Use `setsid` for processes that must keep running.

## TCP ports of the guest

`kiln forward` makes servers in the guest available on the loopback address of the host:

```console
$ kiln forward web 8080:80 5432
127.0.0.1:8080 -> 80
127.0.0.1:5432 -> 5432
```

The command runs until the VM stops or Ctrl-C. `0:80` selects a free port of the host. All users of
the host can connect to these ports.

The [SDKs](sdk/README.md) return the connection as a stream of their language, without a port on the
host.

- **The guest needs no network card.** The agent connects to `127.0.0.1`, or else to `::1`. A server
  can therefore listen on the loopback address only. The interface `lo` must be up, which init
  systems such as systemd ensure. With another init process, run `ip link set lo up`.
- **A connection waits for its server.** If no program listens on the port, Kiln retries for 10 s.
  `--wait` changes this limit. It also applies to a server that is too busy to accept the
  connection, for which the agent waits up to 40 s.
- **Each direction ends separately.** A client can end its request and still receive the response. A
  connection that breaks is reset, so a client can tell it from a complete one.
- **At most 256 connections** are possible at once, together with the commands and copies in
  progress. Kiln closes further ones.
- **The agent must support connections.** An older agent causes the error
  [`KILN-E0909`](errors.md#kiln-e0909).
- **A restored VM or a clone has no connections.** Run `kiln forward` with its name to open new
  ones.

To make a server available to other hosts, use a network card with a [published
port](networks.md#userspace-networking).

## Size limits

The guest determines how much it sends. For an untrusted guest, limit the size of each copy:

```console
$ kiln cp --max-size=100MiB web:/srv/out .
```

The size includes the content of all files, and 4 KiB for each file, directory and link in a copied
directory. If the guest sends more, the copy stops with the error
[`KILN-E0910`](errors.md#kiln-e0910), and most of the content up to the limit remains.

The SDKs have the same limit, and one for the output of commands:

| | Maximum size of a copy | Maximum size of the output |
|---|---|---|
| Rust | `GuestAgent::with_max_copy_size` | `GuestAgent::with_max_output` |
| Go | `WithMaxCopySize` | `Cmd.MaxOutput` |
| Python | `copy_out(…, max_size=…)` | `run(…, max_output=…)`, `start(…, max_output=…)` |
| TypeScript | `copyOut(…, { maxSize })` | `run(…, { maxOutput })`, `start(…, { maxOutput })` |
| Default | unlimited | 16 MiB for output in memory, otherwise unlimited |

The maximum size of the output applies to the standard output and the standard error together. A
command that writes more is killed. The caller receives an error, with the output up to the limit.

## Additional vCPUs

Linux leaves a vCPU offline that is [added to a running VM](hotplug.md#vcpus). The agent brings it
online, for which `/sys` must be mounted. If the kernel command line contains `maxcpus`, the agent
leaves the vCPUs that are offline at its start unchanged.

## Wall clock on aarch64

After a pause, a restore or the [sleep of a Mac](macos.md#differences), the clocks of an aarch64
guest advance by at most 10 s ([decision 0116](decisions/0116-aarch64-restore.md)). After a longer gap, the agent sets the wall clock to the
time of the host. It reads this time from the real-time clock in `/sys/class/rtc`, so `/sys` must be
mounted. The agent does not change the clock of a guest that:

- had a different time from the host before the gap;
- was restored with `--clock continue`.

## Host name and addresses of a fork

A clone has the same host name, IP address and MAC address as its parent, as seen by programs inside
it. This is harmless if each clone has its own network, which `backend = "automatic"` provides. If
the parent and clones are to share a network, give each clone its own identity before you connect
it:

```console
$ kiln fork web
web-1
$ kiln exec web-1 -- sh -c 'hostname web-1
    ip link set eth0 address 02:00:00:00:00:09
    ip addr add 10.0.0.9/24 dev eth0 && ip addr del 10.0.0.2/24 dev eth0'
```

Connections that use the old address are dropped. The guest image needs `ip` and `hostname`, both of
which BusyBox provides. The same procedure works after a restore.

## Security

Anyone who can use the VM's vsock socket on the host can use the agent: the VM's user and root. The
agent executes their requests as root in the guest. It serves nobody else. Programs in the guest
cannot reach it. No part of it is exposed on a network, unless [`kiln expose`](remote-access.md)
serves the API of the VM. Each client with a certificate can then use the agent.

The agent creates copied files as root, and other users of the guest can own a directory in the path
of the destination. It follows a symbolic link of such a user only if the path ends in a directory of
the same user. Links of root, such as `/var/run`, are always followed. If the agent refuses a link,
use the path of its target. The agent of Kiln 1.0 follows all links.

## Protocol

This section is for clients that talk to the agent directly from another language. The SDKs
implement the whole protocol.

Connect to the VM's vsock socket, send `connect 1023` followed by a line feed, and read the reply
line, `connected`. A reply of `refused port-closed` means that the agent is not listening yet. Both
sides then exchange messages:

| Bytes | Field |
|---|---|
| 1 | Message kind |
| 4 | Content length, little-endian; at most 65536 |
| … | Content |

| Kind | From | Content |
|---:|---|---|
| 1 | host | The connection's request, in JSON. Sent first, and only once |
| 2 | host | `{"signal": 15}`, or `{"resize": {"rows": 24, "columns": 80}}` |
| 3 | both | A file, directory or link being copied, in JSON |
| 4 | host | Command input, or content of the last file. An empty message marks the end |
| 5 | guest | Command output, or content of the last file |
| 6 | guest | The command's standard error output |
| 7 | guest | Exit status: `{"exited": 0}` or `{"signalled": 9}` |
| 8 | guest | Refusal: `{"reason": "not-found", "message": "…"}` |
| 9 | guest | The connection to a TCP port is established: `{}` |
| 10 | guest | The properties of the running program: `{"terminal": true, "input": true}` |

A message of kind 7 or 8 is the last one. The guest then discards further input for up to 10 s,
until the host closes the connection. The refusal reasons are `not-found`, `not-permitted`,
`invalid-request`, `port-closed`, `connection-reset`, `no-program`, `busy` and `failed`. Treat any
other reason as `failed`. If the host closes the connection before that message, the agent
terminates the command.

A connection's request is one of the following. The optional fields are those of `run`
except `program`, and `terminal`. A `terminal` needs both of its fields:

```json
{ "run": { "program": "ls", "arguments": ["-l"], "environment": { "LANG": "C" },
           "directory": "/srv", "user": "www", "terminal": { "rows": 24, "columns": 80 } } }
```

```json
{ "write_files": { "path": "/srv", "name": "site" } }
```

```json
{ "read_files": { "path": "/srv/site" } }
```

```json
{ "connect": { "port": 8080 } }
```

```json
{ "attach": { "terminal": { "rows": 24, "columns": 80 } } }
```

```json
{ "attach_running": { "terminal": { "rows": 24, "columns": 80 } } }
```

`user` is a name or an ID, optionally with a group, such as `1000:1000`. The agent of Kiln 1.0 accepts
only a name. `name` is the name given to the copy if `path` is a directory. If `name` is empty, the agent refuses
a directory as `path`. The root of the copy is an entry with no names in its `path`, and the
contents of a directory follow the directory's entry:

```json
{ "path": ["pages", "index.html"], "kind": "file", "mode": 420 }
```

`kind` is `file`, `directory`, or `link` with a `target`. **Check every name that a guest sends:**
reject empty names, `.`, `..` and any name containing `/`, and never open a directory through a
link. Read output while you send input, or both sides may deadlock.

The request `attach` connects to the main program of a VM from a container image. The program starts
with this request, and the messages are those of `run`. The agent accepts it once, and only if the
initramfs requires the program to wait for a client. If the connection ends, the program continues, and
its output goes to the serial console.

The request `attach_running` connects to the same program while it is running. The agent answers
with a message of kind 10, and the messages of `run` follow:

- `terminal` in the answer is true if the program has a terminal, and `input` if it accepts input.
- If the connection ends, the program continues, and another client can attach.
- The agent refuses the request with `busy` if another client is attached, and with `no-program` if
  the VM is not from a container image. An older agent refuses it with `invalid-request`.
- The agent closes the connection of a client that reads no output for 5 s.

The agent answers the request `connect` with a message of kind 9, or refuses it with `port-closed`.
An older agent refuses it with `invalid-request`. After that:

- Both sides send data in messages of kind 4 and 5. An empty message ends the data of its sender,
  and the other direction continues.
- After the end of both directions, the agent sends a message of kind 7.
- If the server resets the connection, the agent sends a refusal with `connection-reset`.
- If the host closes the vsock connection before its empty message, the agent resets the connection
  to the server.

## Internals

| Crate | Content |
|---|---|
| [`kiln-agent`](../crates/kiln-agent/README.md) | the program in the guest |
| [`kiln-agent-protocol`](../crates/kiln-agent-protocol/README.md) | the messages between the host and the guest |

Decision records:

- [0074](decisions/0074-the-guest-agent.md): The guest agent
- [0198](decisions/0198-connections-to-tcp-ports-of-the-guest.md): Connections to TCP ports of the
  guest
- [0199](decisions/0199-size-limits-for-guest-data.md): Size limits for guest data
- [0225](decisions/0225-clients-of-a-running-program.md): Clients of a running program
