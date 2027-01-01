# Code sandbox

An HTTP service that runs untrusted programs, such as the submissions to a coding site or the code
that an AI agent writes. Each program runs in a VM of its own, which is removed afterwards.

```console
$ curl http://127.0.0.1:8000/runs --json '{"language": "python", "code": "print(6 * 7)"}'
{"outcome": "exited", "exit_code": 0, "stdout": "42\n", "stderr": ""}
```

## How it works

A VM uses hardware virtualization to isolate the program from the host, but the boot of a guest and
the start of an interpreter take too long for each request. The service therefore boots one VM, the
*template*, and runs each program in a [fork](../../docs/forks.md) of it:

```text
start:    boot the template ── run the interpreter once ── pause

request:  fork ── copy the program in ── run it ── remove the VM ── response
```

- **The template is paused**, so that it uses no CPU time. It also writes nothing to its disk.
  Otherwise, each fork could add a [layer](../../docs/forks.md#shared-and-separate-state) to the
  disk, which can have 16 of them.
- **Each fork starts from the same state.** It has its own memory and its own overlay, which are
  deleted with the VM. No program sees the files or processes of another.
- **The files of the interpreter are already in the memory** of each fork.

| Limit | Enforced by | Option | Default |
|---|---|---|---|
| Time | the service, which removes the VM | `--seconds` | 10 s |
| Memory | the size of the VM | `--memory` | 256 MiB, including the guest kernel |
| Output | the service, which stops reading and ends the program | `--output` | 64 KiB for both streams together |
| Network | the VM, which has no network card | | no network |
| Disk | the size of the image | | 1 GiB for the guest of the quick start |
| CPU | the VM, which has one vCPU | | 1 |
| Programs at the same time | the service, which responds with status 503 | `--runs` | 4 |

## Run it

After the [preparation](../README.md#preparation), start the service in the repository. It needs
Python 3.11 or later, and no other packages:

```bash
export PYTHONPATH=sdk/python/src:examples/code-sandbox
python3 -m code_sandbox --kernel guest/vmlinux --image guest/rootfs.ext4
```

Send programs from another terminal. The option `--json` requires curl 7.82 or later:

```bash
curl http://127.0.0.1:8000/runs --json \
  '{"language": "python", "code": "print(input()[::-1])", "stdin": "drawer"}'
curl http://127.0.0.1:8000/runs --json '{"language": "python", "code": "while True: pass"}'
curl http://127.0.0.1:8000/runs --json '{"language": "shell", "code": "ls /sys/class/net"}'
```

```text
{"outcome": "exited", "exit_code": 0, "stdout": "reward\n", "stderr": ""}
{"outcome": "time-limit", "exit_code": null, "stdout": "", "stderr": ""}
{"outcome": "exited", "exit_code": 0, "stdout": "lo\n", "stderr": ""}
```

`outcome` is `exited`, `time-limit`, `output-limit` or `guest-failed`. The last one means that the
program has made its guest unusable, for example with a shutdown. If a signal has killed the program,
`exit_code` is the negative number of the signal, such as -9 after the guest ran out of memory.

Ctrl-C or `SIGTERM` ends the service. It finishes the programs in progress, and then removes the
template.

## Security

The guest is hostile: a program is root in its VM, and can replace its kernel. These layers protect
the host:

1. **The VM.** The program can reach only the virtual devices: a disk, vsock, and those that every VM
   has.
2. **The confinement of the VM process.** System call filters and Landlock [always
   apply](../../docs/threat-model.md#defences). The process still runs as the user of the service.
3. **A jail**, with the option `--jail-user`. Use it for code from strangers:

   ```bash
   sudo env PATH="$PATH" PYTHONPATH="$PYTHONPATH" python3 -m code_sandbox \
     --kernel guest/vmlinux --image guest/rootfs.ext4 --jail-user 61001
   ```

   The VM processes then run as this user without privileges. They see only copies of the kernel and
   the image, in an empty network, and a control group limits their memory and threads together. No
   other process on the host may use the user ID. The service itself runs as root, which the jail
   requires.

**Results are claims of the guest.** A program can forge its output and its exit code. The service
limits their size, returns them as JSON strings, and never interprets them.

**One service is for one tenant.** All forks share memory with the template, and the VMs of a
template share one jail. A program can therefore learn from the timing of memory accesses [what other
programs do](../../docs/threat-model.md#a-family-of-forks-is-one-tenant). Run a service with its own
user ID for each customer.

## Changes for production

- **Authentication, TLS and quotas.** The service has none of them, and listens on the loopback
  address. Put a reverse proxy in front of it. Python's `http.server` also has no protection against
  clients that open many connections.
- **Remaining processes after a crash.** If the service is killed with `SIGKILL`, its VMs continue to
  run. Run it as a systemd unit, which ends all processes of its control group.
- **Latency.** Create forks in advance with `paused=True`, and
  [resume](../../docs/cookbook.md#keep-clones-ready) one for each request.
- **CPU time and disk bandwidth.** Add `cpu.max` to the control group limits in `vm_process.py`, and
  a [`rate_limit`](../../docs/disks.md#rate-limits) to the disk in `template.py`.
- **Host disk space.** The overlays are in the directory for temporary files, `TMPDIR`. Each can grow
  to the size of the image, so reserve this space for `--runs` programs.
- **Host settings.** Follow [the checklist of the threat
  model](../../docs/threat-model.md#what-you-have-to-do), which includes simultaneous multithreading
  and updates.
- **Other languages.** Add the packages to the image, a command to `INTERPRETERS` in `sandbox.py`, and
  a command to `Guest.warm_up` in `vm_process.py`.

## Files

| File | Content |
|---|---|
| [`service.py`](code_sandbox/service.py) | the HTTP interface |
| [`sandbox.py`](code_sandbox/sandbox.py) | the execution of one program, and its result |
| [`template.py`](code_sandbox/template.py) | the template and its forks |
| [`vm_process.py`](code_sandbox/vm_process.py) | the VM process, with and without a jail |
| [`limits.py`](code_sandbox/limits.py) | the limits |
| [`tests`](tests), [`labtests`](labtests) | the tests without and with real guests |
