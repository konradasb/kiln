# CI runner

A command that runs the jobs of a CI pipeline in VMs. It prepares one VM with the project and its
dependencies, and runs each job in a clone of this VM. A job can install packages, change files and
leave processes behind without affecting any other job or the host.

```console
$ ./ci-runner --kernel guest/vmlinux --image guest/rootfs.ext4 --project my-project
```

It prints the result and the duration of each job, and saves the logs and the output files.

## How it works

A pipeline spends much of its time on work that all jobs have in common: a checkout, the installation
of dependencies, a first build. The runner does this work once, in the *parent* VM, and then
[forks](../../docs/forks.md) the VM for each job:

```text
                                          ┌─ fork: unit-tests ── log, output.tar ── remove
boot ── copy project ── prepare ── pause ─┼─ fork: lints ─────── log, output.tar ── remove
                                          └─ fork: package ───── log, output.tar ── remove
```

- **A fork has the memory and the disk of the parent**, so the page cache is warm, and services that
  `prepare` has started, such as a database, are running. Their network connections, and those to the
  guest agent, are closed.
- **Each job has its own overlay.** It receives what the job writes to its disk, and is deleted with
  the VM. No VM writes to the image.
- **At most `--parallel` jobs run at the same time.** The others wait.
- **The VMs have no network**, unless `--reach` lists destinations. Each VM then has a network of its
  own with this [allowlist](../../docs/networks.md#guest-egress-policy).

## Run it

After the [preparation](../README.md#preparation), build the runner in the repository with Go 1.25 or
later, and run the pipeline of the [example project](example-project):

```bash
go build -C examples/ci-runner -o "$PWD/ci-runner" .
./ci-runner --kernel guest/vmlinux --image guest/rootfs.ext4 \
  --project examples/ci-runner/example-project
```

The file `pipeline.json` of the project describes the jobs:

```json
{
  "prepare": "python3 -m compileall -q .",
  "jobs": [
    { "name": "unit-tests", "script": "python3 -m unittest --verbose", "time_limit": "1m" },
    { "name": "package", "script": "mkdir output; …" }
  ]
}
```

`prepare` and each `script` are shell scripts, which run in the directory of the project and stop at
the first command that fails. The default time limit is 10 minutes. The runner writes the results to
the directory `results`, which must not exist yet:

| File | Content |
|---|---|
| `summary.json` | the result and the duration of each job |
| `prepare.log` | the output of `prepare` |
| `NAME/log` | the output of a job, at most 16 MiB |
| `NAME/output.tar` | the directory `output` of the project after the job, if the job has created it, at most 256 MiB |

The exit code is 0 if all jobs have passed, and 1 otherwise. Ctrl-C or `SIGTERM` ends all VMs. `-h`
lists the options.

To let the jobs download packages, install [passt](../../docs/networks.md#userspace-networking) and
name the servers:

```bash
./ci-runner --kernel guest/vmlinux --image guest/rootfs.ext4 --reach 'pypi.org,files.pythonhosted.org' \
  --project examples/ci-runner/example-project --results results-with-network
```

## Security

Whoever can change a project can run code in its pipeline, so the guests are not trusted. The VM and
the [confinement of its process](../../docs/threat-model.md#defences) protect the host. The runner
adds:

- **Limits for everything that a guest sends.** A job fails if its log or its output exceeds the
  maximum size.
- **No unpacking on the host.** `output.tar` can contain any names and links. Unpack it only in an
  empty directory, without root privileges, and with a program that refuses paths outside the
  directory.
- **Checked names.** The names of jobs become file names on the host, so they contain only lowercase
  letters, digits and hyphens.
- **No control characters in the terminal.** The runner removes them from error messages. The logs
  contain them, so use `less` or `cat -v` for logs.

**One run is for one tenant.** The parent and its forks [share
memory](../../docs/threat-model.md#a-family-of-forks-is-one-tenant), and the results are claims of the
guest: a job can report success without doing its work.

## Changes for production

- **A jail** for the VM process, with `kiln.LaunchInJail`. Without one, the process runs as the user
  of the runner. The [code sandbox](../code-sandbox) shows the necessary steps in Python.
- **A queue.** The runner takes one pipeline from a file. In a service, call `startParent` for each
  revision of a project, and `runAll` for its jobs.
- **Reuse of the parent.** To keep the prepared state for later pipelines, save the parent as a
  [snapshot](../../docs/snapshots.md), with the hash of the lock files of the project as its name.
- **Secrets.** The runner passes none. Give them to individual jobs after the fork, in the field
  `Env` of the command. Everything in the parent is visible to all jobs.
- **Separate access to the network.** `prepare` and all jobs have the same allowlist. A job can have a
  shorter one: call `Client.Update` for its VM before the script starts.
- **Remaining processes after a crash.** If the runner is killed with `SIGKILL`, its VMs continue to
  run. Run it as a systemd unit, which ends all processes of its control group.
- **Host resources.** Memory for `--parallel` jobs and the parent, and disk space for their overlays in
  `TMPDIR`, must be available.

## Files

| File | Content |
|---|---|
| [`main.go`](main.go) | the command line, and the order of the steps |
| [`pipeline.go`](pipeline.go) | the pipeline file, and its validation |
| [`parent.go`](parent.go) | the parent VM and its forks |
| [`runner.go`](runner.go) | the jobs, their limits and their results |
| [`kvm_test.go`](kvm_test.go) | the tests with real guests |
