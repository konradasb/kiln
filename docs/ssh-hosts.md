# VMs on several hosts

One `kiln` client can manage the VMs of several hosts over SSH. A host is a Linux server on which
`kiln` is installed, and which `ssh` can reach. The host needs no daemon, no additional open port and
no certificate. The client can also be a Mac with Apple Silicon.

```console
$ kiln host add fra1 root@10.0.0.2
$ kiln host add fra2 root@10.0.0.3
$ kiln --host fra1 run --detach --name web alpine -- sleep infinity
web
$ kiln ps --all-hosts
HOST  NAME  STATE    VCPUS  MEMORY  PROCESS
fra1  web   running  1      256MiB  4711
$ kiln exec fra1/web -- uname -r
$ kiln stop fra1/web
```

To give a client access to only one VM, or without a login on the host, use
[remote access](remote-access.md) with certificates.

## Hosts

| Command | Effect |
|---|---|
| `kiln host add NAME DESTINATION` | Adds a host. The command does not connect to it |
| `kiln host ls` | Shows whether each host is reachable, its version of Kiln, its free CPUs and memory, its CPU model and the number of its VMs |
| `kiln host rm NAME…` | Removes hosts from the list. Their VMs keep running |

A destination has the same form as for `ssh`: `[USER@]ADDRESS`, `ssh://[USER@]ADDRESS[:PORT]`, or a
host in `~/.ssh/config`. VMs belong to a user, so the commands manage the VMs of the user in the
destination.

Kiln starts the `ssh` program of the client. Your configuration, keys, agent, jump hosts and known
hosts therefore apply, and Kiln never changes the checks of host keys. Connect once with
`kiln --host fra1 version` to confirm the key of a new host.

The list is the file `~/.config/kiln/hosts.json`, or `$XDG_CONFIG_HOME/kiln/hosts.json`. Other
programs can write it too:

```json
{
  "hosts": {
    "fra1": { "destination": "root@10.0.0.2" }
  }
}
```

## Two forms of commands

| | `kiln COMMAND HOST/VM` | `kiln --host HOST COMMAND` |
|---|---|---|
| Runs | on the client, and uses the API of the VM | on the host |
| Paths | **files of the client** | **files of the host** |
| Names of VMs | `HOST/VM` | as on the host, without `HOST/` |
| Commands | those for an existing VM | all |

```sh
kiln cp site fra1/web:/srv                           # the directory `site` of the client
kiln snapshot create fra1/web web.snapshot           # a snapshot on the client
kiln --host fra1 snapshot create web /srv/web.snapshot   # a snapshot on the host
kiln --host fra1 run -f /srv/vm.toml                 # a spec and disks on the host
```

### `HOST/VM`

`HOST/VM` replaces the name of a VM in `start`, `stop`, `pause`, `resume`, `rm`, `inspect`, `logs`,
`console`, `attach`, `exec`, `cp`, `forward`, `events`, `metrics`, `dump`, `debug`, `balloon`,
`reclaim`, `resize`, `update`, `device rm` and `snapshot create`.

- **Both parts are names**, with exactly one slash between them. The host must be in the list. The
  name of the VM can be a unique prefix, as on the host.
- **A path that begins with `/`, `./` or `../` is never `HOST/VM`.** `cp` and `migrate` also accept
  paths, and interpret `fra1/web` as a VM only if the list has a host `fra1`. Write `./fra1/web` for
  the file.
- **Several VMs** can be on different hosts: `kiln stop fra1/web fra2/web db`. The hosts work at the
  same time.
- **`fork`, `device add`, `disk merge --vm`, `snapshot record`, `expose` and `migrate`** need files
  or sockets of the host. They fail with [`KILN-E1004`](errors.md#kiln-e1004) and name the command
  with `--host`.

### `--host`

`--host` precedes the command. The process becomes `ssh`, which runs the same command on the host:

- Input, output, the terminal, Ctrl-C and the exit code are those of the command. The exit code 255
  means that `ssh` has failed.
- The host gets a terminal only if standard input, output and error of the client are terminals.
- `ssh` reads standard input, also for a command that does not. In a shell loop, add `</dev/null`.
- The output of the host is not filtered, as with `ssh`. The commands with `HOST/VM` escape the
  control characters in messages and tables.

## All hosts

`kiln ps --all-hosts` and `kiln host ls` query all hosts at the same time. A host that does not
answer within 20 s does not affect the others: the output shows their results, standard error names
the failed host, and the exit code is that of the first failure, such as 1 for an unreachable host.
These commands ask no questions, so a host that needs a password or a confirmation of its key counts
as unreachable.

`--output json` prints a document with the host of each VM:

```json
{
  "vms": [{ "host": "fra1", "name": "web", "state": "running" }],
  "failures": [{ "host": "fra2", "code": "KILN-E1003", "detail": "cannot connect to the host `fra2`: …" }]
}
```

Each entry of `vms` has all fields of `kiln ps --output json`. `kiln host ls --output json` prints
`hosts`, each with `name`, `destination` and `state`. The state is `ready`, `unreachable` or
`unusable`. A ready host has the field `status`, and any other host the field `problem`.

VMs of the client itself are not part of the list.

## Migration between two hosts

The source connects to the destination itself, and not through the client. The source therefore needs
its own SSH access and its own list of hosts:

```sh
kiln --host fra2 serve --detach --name web     # the process that receives the VM
kiln --host fra1 host add fra2 root@10.0.0.3   # once, in the list on fra1
kiln --host fra1 migrate web fra2/web
```

SSH encrypts the memory of the guest. [Live migration](migration.md) describes the requirements.

## Requirements and versions

- **`kiln` must be in the `PATH` of commands over SSH**, which is often shorter than that of a login.
  `/usr/local/bin` and `/usr/bin` are suitable directories.
- **The versions can differ.** `HOST/VM` needs a version of Kiln with `kiln host` on the host too. An
  older version on the host leads to an error that names the solution. `kiln ps --all-hosts`,
  `kiln inspect HOST/VM` and `kiln --host` also work with older versions. With `--host`, the version
  on the host determines the commands and flags.

## Connections

`ssh` keeps a connection open for 60 s after its last use, so that the next command needs no new
authentication. A background process of `ssh` on the client has this connection, and then ends. Its
socket is in `$XDG_RUNTIME_DIR/kiln-ssh` or `~/.cache/kiln/ssh`, which only the user can open.

For requests to a VM, `ssh` runs `kiln relay` on the host, which ends with the request.

## Security

- **A client has all rights of the user on the host**, because it can log in as this user.
- **A compromised host cannot use the client.** Kiln does not forward the SSH agent, the display or
  ports, limits the size of answers, and escapes control characters in them.
- **Names and arguments never become shell code or options of `ssh`.** Kiln quotes each argument for
  the login shell of the user on the host. This shell must have the quotes of `sh`, unlike `csh`.

## Limits

- Without a terminal, a command with `--host` can continue on the host after Ctrl-C on the client.
  `kiln logs --follow` ends within 0.2 s.
- If only the `kiln` process on the client is killed with `SIGKILL`, a relay on the host can remain
  for up to 10 minutes.
- A stopped VM has no API. `inspect`, `logs`, `metrics`, `start` and `rm` work with it.

The reasons for this design are in [decision 0255](decisions/0255-hosts-over-ssh.md).
