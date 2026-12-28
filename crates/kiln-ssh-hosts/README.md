# kiln-ssh-hosts

Hosts with VMs that a client reaches over SSH.

**Used by** `kiln host`, `kiln ps --all-hosts` and all commands that accept `HOST/VM` · **No `unsafe`**

## The problem

The VMs of a user on one host belong to no service: each VM is a process with an API socket in the
runtime directory of the user. Other hosts cannot reach these sockets. `kiln expose` makes one of them
available over TCP, but requires a certificate authority, an open port and a process for each VM.

Servers usually accept SSH connections already, and the client has a key for them. This crate uses
SSH to run `kiln` on such a host. It needs neither a daemon nor a port, and grants no new rights:
whoever can log in as a user can already control the VMs of this user.

## Background: SSH

- **Remote commands.** `ssh DESTINATION COMMAND` runs a command on another host, and connects its
  standard files with those of the `ssh` process. SSH passes the command as one text to the login
  shell of the user, and not as a list of arguments.
- **Exit codes.** `ssh` ends with the exit code of the command, or with 255 if there is no
  connection.
- **Shared connections.** A new connection needs several round trips and an authentication. With the
  option `ControlMaster`, the first `ssh` process leaves a background process with the connection.
  Later `ssh` processes use it through a Unix socket.
- **Questions.** `ssh` asks for passwords and for the confirmation of unknown host keys on the
  terminal. With the option `BatchMode`, it fails instead.

## How it works

```mermaid
flowchart LR
    subgraph client["computer of the user"]
      program["client of the API<br>(kiln-sdk)"]
      thread["thread"]
      ssh["ssh"]
      master["ssh in the background,<br>for 60 s after the last use"]
    end
    subgraph host["host"]
      sshd["sshd"]
      relay["kiln relay"]
      vm["VM process"]
    end
    program <-- "pair of sockets" --> ssh
    thread -. "ends" .-> ssh
    ssh <--> master
    master <-- "SSH" --> sshd
    sshd <--> relay
    relay <-- "API socket" --> vm
```

**Documents.** `Host::vms`, `Host::vm` and `Host::status` run `kiln ps`, `kiln inspect` and `kiln host
status` on the host, and parse their JSON output. Messages of Kiln on the host are JSON lines on
standard error, so errors keep their code and their fix.

**API connections.** `Host::client` returns a client of `kiln-sdk` for one VM. For each request, it
starts `kiln relay` on the host, which connects its standard files with the API socket. The relay
first prints a line. Everything before this line is from the start-up files of the shell, and an end
without the line is an error with a reason.

**End of a connection.** An `ssh` process without output does not notice that its reader has gone.
A thread therefore waits for the end of the client's socket, and then ends the process. A program
calls `end_connections` before it exits, because its threads end with it.

**The list of hosts** is a JSON file in the configuration directory of the user. A change locks the
directory, reads the current file, and replaces it with a new one.

### Security

| Threat | Measure |
|---|---|
| A destination or a host name is an option of `ssh` | Both begin with a letter or a digit, or the destination with `ssh://`. The user part and the host part of a destination cannot begin with `-` either. `--` precedes the destination |
| An argument is shell code on the host | Every argument is quoted for the shell of the host. Tests pass arbitrary bytes through a real shell |
| A host impersonates another one | `ssh` checks host keys as configured by the user. No option of this crate affects the check |
| A compromised host uses the SSH agent of the user | The agent, the display and configured ports are not forwarded |
| A compromised host sends endless data or no answer | The size of documents and messages is limited. Unattended requests have a time limit |
| A compromised host sends control sequences for the terminal | Texts are returned unchanged, and the caller must escape them. Names of VMs are checked |
| Another user connects to the sockets of shared connections | Only the user can open their directory |

## How it fails

`HostError` has the reason and a fix:

| Situation | Error | Detected by |
|---|---|---|
| No connection, or a refused key | `NotReached` | exit code 255, with the message of `ssh` |
| No `kiln` in the `PATH` of the host | `NoKiln` | exit code 127 |
| `kiln` on the host does not know the command | `TooOld` | exit code 2 without a JSON line |
| No answer in time | `TimedOut` | 20 s, or 120 s if the user can answer questions |
| Kiln fails on the host | `Failed` | JSON lines with an error code |
| Anything else | `InvalidAnswer` | |

A connection to a host that disappears ends after 45 s, because `ssh` then has no reply to three
messages.

## Comparison

| | Firecracker | Cloud Hypervisor | libvirt | Kiln |
|---|---|---|---|---|
| Client for other hosts | no | no | `virsh -c qemu+ssh://` | `kiln host` |
| Requirement on the host | | | the daemon `libvirtd` | the `kiln` program |
| Hosts per command | | | one | one, or all for `kiln ps` |

## Files, tests and decisions

- `host_list.rs`, `destination.rs`: the hosts of the user and their addresses
- `host.rs`: the operations on a host
- `ssh_program.rs`, `connection_sharing.rs`: the options of `ssh`, and its shared connections
- `remote_command.rs`: the command line for the shell of the host
- `ssh_process.rs`, `host_output.rs`: processes of `ssh`, and the output of a command on the host
- `connection.rs`: connections to the API through `kiln relay`
- `error.rs`: the errors and their fixes

The tests replace `ssh` with a script that runs the command line on the same computer, and need
neither SSH nor KVM. `crates/kiln/tests/ssh_hosts.rs` tests the commands of `kiln` in the same way.

- [0255: Hosts over SSH](../../docs/decisions/0255-hosts-over-ssh.md)
