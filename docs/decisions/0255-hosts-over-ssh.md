# 0255: Hosts over SSH

**Status.** Replaced by [0260](0260-one-host-for-each-client.md) before its first release. Kiln
contains none of the commands below.

**Context.** Each host has its own `kiln`, without a daemon. To manage the VMs of several hosts, a
user either logs in to each of them, or runs `kiln expose` with certificates for each VM
([0110](0110-url-of-a-remote-vm-in-commands.md)). Neither shows the VMs of all hosts. The client on
macOS had no `ps` and no `run` ([0152](0152-client-commands-on-macos.md)). libvirt solves this with
`virsh -c qemu+ssh://host/system`, which reaches the daemon of the host through SSH.

**Choice.**

1. **The transport is the `ssh` program of the user.** Its configuration, agent, jump hosts and
   known hosts apply, and Kiln contains no implementation of SSH. Kiln adds options only against
   forwarding, for time limits and for shared connections, and never changes the checks of host
   keys.
2. **Only the `kiln` program runs on the host.** Documents are the JSON output of `kiln ps`,
   `inspect` and `host status`. API connections go through `kiln relay --announce NAME`, which
   resolves the name on the host. The first line of the relay separates its output from that of
   shell start-up files, and an early end from a lost connection.
3. **`ssh` shares connections** with `ControlMaster`, and ends them after 60 idle seconds.
   Otherwise, each request would authenticate the user again. The sockets are in a private
   directory.
4. **`HOST/VM` refers to a VM, and `--host HOST` runs a command.** With `HOST/VM`, the command runs
   on the client and paths are those of the client. With `--host`, everything is on the host. One
   rule for each form replaces a rule for each flag. `run` and other commands without an existing VM
   have only `--host`.
5. **`HOST/VM` has exactly one slash between two valid names.** Names of VMs contain no slash, so no
   existing name changes its meaning. Commands that also accept paths look into the list of hosts
   first.
6. **`--host` precedes the command, which is not parsed on the client.** Kiln on the host can have
   other flags, and the words after `exec -- ` belong to the guest. The process becomes `ssh`, so
   terminals, signals and exit codes need no code.
7. **Changes of the state run as commands on the host**, once for all VMs of the host. `start` needs
   a new process there, and `rm` its files.
8. **Every argument is quoted for a POSIX shell**, because SSH passes one text to the login shell.
   Destinations cannot begin with `-`, and `--` precedes them.
9. **The hosts are in `hosts.json`.** The file replaces the old one atomically, under a lock. An
   unknown field is an error, because the next change would remove it.
10. **Each host fails alone.** Commands for all hosts are unattended, wait at most 20 s, print the
    other results, and exit with the code of the first failure.
11. **The crate `kiln-ssh-hosts` contains all of this without output for users**, so that other
    programs can use it.

**Limits.**

- Several SSH prompts cannot share a terminal, so queries of all hosts ask no questions.
- Without a terminal, SSH does not pass signals on. A command with `--host` can then continue on the
  host after Ctrl-C. A relay ends when its connection does, or after 10 minutes of silence.
- Login shells without the quotes of `sh`, such as `csh`, are not supported.

**Rejected.**

- **A daemon or a control plane on the hosts.** It would be another service with its own access
  control, updates and failures.
- **Forwarding of the API socket** (`ssh -L`). It needs the path of the socket and a local socket
  with a lifetime of its own, and does not work if the administrator of the host has disabled
  forwarding.
- **An SSH library.** It would not support all of the configuration of the user, and add code that
  handles keys.
- **`--host` for each command.** Each command would have to say which of its paths are on the host.
- **URLs such as `ssh://host/web`.** They are longer, and contain the address in every command.
- **Migration through the client.** `kiln migrate fra1/web fra2/web` would send the memory of the
  guest through the connection of the user, whose speed determines the pause. The source host
  connects to the destination instead, with `kiln --host fra1 migrate web fra2/web`.
