# kiln-agent

Guest agent for command execution, file copies and connections to servers, and init process of guests
from container images.

**Runs in** the guest, as root · **Linux only** · **No `unsafe`**

## The problem

A VM is isolated from its host, so the host cannot simply start a program in it. Most users install
an SSH server, which needs a network, a key and an account. A clone of the VM then has the same host
key as the original.

With this agent in the guest, three commands are sufficient, even for a guest without a network:

```console
$ kiln exec web -- uname -r
6.18.53
$ kiln cp site web:/srv
$ kiln forward web 8080
127.0.0.1:8080 -> 8080
```

The agent is optional. It is a static program of less than 1 MB. Images from `alpine` to `debian`
can use it without other packages. [docs/guest-agent.md](../../docs/guest-agent.md) describes the
installation.

## Background: how a program starts

On Unix, a new process starts as a copy of its parent (*fork*), and then replaces itself with
another program (*exec*). Between these two steps, it can change its own properties: the user, the
working directory, or the terminal. After *exec*, the new program cannot be configured any more.

A *terminal* is needed for interactive programs such as a shell. Linux can create a virtual one, a
*pseudoterminal*. One end belongs to the program, and the other one to the agent.

## How it works

```mermaid
flowchart LR
    client["kiln exec<br>(host)"] <-->|vsock port 1023| agent["kiln-agent<br>(one thread per connection)"]
    agent -->|starts itself again| launcher["launcher"]
    launcher -->|"sets the session, user<br>and directory, then exec"| command["command"]
    command <-->|pipes or terminal| agent
```

- **The launcher is a second instance of the agent.** It prepares itself, and then becomes the
  command. In Rust, running code between fork and exec would otherwise require `unsafe`.
- **One message at a time.** The agent reads no more input from the host until the command has
  consumed the previous input. A slow command therefore does not fill the memory of the guest.
- **File copies** use [`kiln-file-copy`](../kiln-file-copy), like the host.

**Connections to servers.** The agent connects to a TCP port on the loopback address of the guest, and
copies the data in both directions with two threads. TCP can end each direction separately, but a
vsock connection through a TLS relay cannot. The end of a direction is therefore a message. If the
host disappears before this message, the agent resets the TCP connection, so that the server does not
mistake a truncated request for a complete one.

**Additional vCPUs.** When the VMM adds a vCPU to a running guest, Linux leaves the vCPU offline.
The kernel sends an event for it to a netlink socket, on which a thread of the agent waits. The
thread then writes to the file `online` of the vCPU in `/sys`.

**The wall clock of an aarch64 guest.** Linux on aarch64 does not tolerate a long jump of its
clocks, so at most 10 s pass for a guest during a pause, between a snapshot and its restore, or
during the sleep of a Mac. The wall clock is then behind. The agent compares the clocks every 5 s. A
jump ends its sleep immediately, and the agent then sets the wall clock from the real-time clock,
which has the time of the host. On x86-64, KVM notifies Linux of the gap, and no correction is necessary.

**Access control.** The agent executes everything as root, so it must accept only the host:

- Port 1023 is reserved for root in the guest. No unprivileged program can impersonate the agent.
- Guest programs can also connect to the port. The agent closes every connection that does not come
  from the host.
- On the host, only the user of the VM and root can open the vsock socket.

**The init process of a container image.** An image contains a program, but no init process. For
`kiln run IMAGE`, Kiln puts the agent and a file with its configuration, `/kiln.json`, into an
initramfs. The kernel then starts the agent as process 1:

```mermaid
flowchart LR
    kernel["kernel"] --> init["init process<br>(process 1)"]
    init -->|"mounts the root disk and /proc, /sys, /dev<br>configures the network"| supervisor["supervisor"]
    supervisor --> program["program of the image"]
    host["kiln run<br>(host)"] <-->|vsock port 1023| supervisor
```

- **The init process** receives all processes whose parent has exited. It waits for any of its children,
  so that they do not remain as zombies.
- **The supervisor** starts the program, and serves the host like the agent in other guests. It waits
  only for its own children. In a single process, one of the two waits could take the exit status that
  the other one needs.
- **Input and output** go to `kiln run` over vsock, or to the serial console of a background VM.
  Later clients, such as `kiln attach`, receive a copy of the output, one client at a time.
- **The power button** makes the supervisor send the stop signal of the image to the program.
- **The end.** After the program has exited, the init process kills the remaining processes, writes all
  data to the disks, unmounts them, and powers the guest off. It reports the exit code to the host with
  an attempt to connect to a vsock port, whose number contains the code. Nothing has to listen on this
  port, so the report also works if the client has gone.

The configuration is JSON, and its text comes from an untrusted image. The agent passes it to `exec` as
separate arguments, and never to a shell.

## How it fails

- **The command does not exist, or is not executable:** the host receives an error with a category.
- **The host disconnects:** all processes of the command receive `SIGTERM`, and `SIGKILL` after 5 s.
  A process that has created its own session keeps running.
- **A command leaves background processes:** the operation ends with the first process. Later output
  of the others is lost.
- **No server listens on the TCP port:** the agent refuses the connection immediately. The host
  decides whether to try again.
- **The server reads no more data after the host has ended the connection:** the agent waits 10 s, and
  then resets the connection.
- **More than 256 connections:** the agent refuses additional connections immediately.
- **The host connects, and sends no request:** the agent closes the connection after 10 s.
- **The VM is restored or forked:** connections do not survive this, so running commands end in the
  new VM.
- **The program of an image cannot start, or the kernel lacks a driver:** the console contains the
  cause, and the guest powers off with the exit code 126 or 127.
- **A client of a running program reads no output for 5 s, or stops for 5 s within a message:** the
  agent closes its connection, and the program continues.
- **The program ignores its stop signal:** the host kills the VM after its time limit.
- **`/sys` is not mounted:** the agent does not bring additional vCPUs online.
- **An aarch64 guest has no real-time clock, or `/sys` is not mounted:** the agent does not correct
  the wall clock.

## Compared with Firecracker and Cloud Hypervisor

Firecracker 1.19.0 and Cloud Hypervisor 55.0 have no guest agent. Firecracker's guide for new users
starts commands in the guest over SSH. A user of either has to write the init process for a container
image.

## Code map

| File | Contents |
|---|---|
| `main.rs` | the entry point for the agent and the launcher |
| `server.rs` | the vsock server |
| `service.rs` | processing of one connection |
| `command.rs` | the search for the program, and its environment |
| `command/launcher.rs` | the launcher |
| `command/session.rs` | a running command with its input and output |
| `command/session/events.rs` | the wait for the events of a command |
| `command/session/groups.rs` | the search for the process groups of a command |
| `command/streams.rs` | pipes and pseudoterminals |
| `init.rs` | the init process for guests from container images |
| `init/root.rs` | the root disk and the virtual filesystems |
| `init/system_files.rs` | the host name, `/etc/hosts` and `/etc/resolv.conf` |
| `init/network.rs` | the address of the network card |
| `init/supervisor.rs` | the program of the image, and the transfer of its data |
| `init/clients.rs` | the clients of the program, one at a time |
| `init/power_button.rs` | the power button |
| `init/end.rs` | the end of all processes, the unmount and the report of the exit code |
| `accounts.rs` | the lookup of users in `/etc/passwd` and `/etc/group` |
| `files.rs` | file copies |
| `tunnel.rs` | connections to TCP servers in the guest |
| `processors.rs` | the activation of additional vCPUs |
| `clock.rs` | the correction of the wall clock on aarch64 |

[`kiln-agent-protocol`](../kiln-agent-protocol) defines the messages.

## Tests

```bash
cargo test -p kiln-agent               # on Linux
```

- The unit tests simulate a host, and check the lookup of programs and users.
- `crates/kiln/tests/background/agent.rs` runs `kiln exec` and `kiln cp` with a real guest.
- `crates/kiln/tests/background/container_programs.rs` and `container_vms.rs` check the init process with
  images: exit codes, signals, terminals, orphans, and the disk after a stop.
- `crates/kiln/tests/background/attached_programs.rs` attaches clients to running programs.
- `crates/kiln/tests/background/forward.rs` transfers 20 MB in both directions with `kiln forward`.
- `crates/kiln/tests/background/resize.rs` changes the number of vCPUs of a guest with the agent.
- `crates/kiln/tests/background/guest_clock.rs` checks the wall clock after a pause of 16 s.

## Design decisions

- [0074](../../docs/decisions/0074-the-guest-agent.md): the agent, its access control, and rejected
  alternatives
- [0200](../../docs/decisions/0200-oci-images.md): the init process for container images
- [0225](../../docs/decisions/0225-clients-of-a-running-program.md): the clients of a running
  program
- [0116](../../docs/decisions/0116-aarch64-restore.md): the time of a restored aarch64 guest
- [0137](../../docs/decisions/0137-vcpu-hotplug.md): vCPU hotplug
- [0198](../../docs/decisions/0198-connections-to-tcp-ports-of-the-guest.md): connections to TCP ports
