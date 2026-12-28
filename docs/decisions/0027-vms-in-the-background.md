# 0027: Background VMs

**Context.** The command line must manage many VMs, each with its own process. Firecracker leaves
this to its users. Cloud Hypervisor has `ch-remote`, which needs a socket path on every invocation.
A daemon could keep a list of VMs, but it would be one more component to run, trust and restart.

**Choice.**

- **The file system is the VM list.** Each VM has a directory in its user's runtime directory.
  `kiln ps` reads these directories and queries each process. There is no daemon.
- **A background VM is a `kiln serve` process.** The command line starts it and then talks to it
  through `kiln-sdk`. Its output goes to files in the VM directory.
- **A lock marks ownership of the directory.** The command that creates a VM locks a file and passes
  it to the VM process as standard input, so the lock is held until that process exits. `rm` and
  `start` wait for the lock. A new process therefore never contends for disks and network with an
  old process that is still exiting.
- **The socket determines whether a VM is alive.** Testing the lock would require acquiring it,
  which could interfere with other processes.
- **A record on the disk** preserves the VM after a restart of the host
  ([0221](0221-records-of-background-vms.md)).
- **The command line writes `vm.json` once**, before the guest runs. `start` recreates a stopped VM
  from this file, and never from what the VM process reports, because the guest may have compromised
  that process.
- **Text from a VM process cannot control the terminal.** Control characters in it are escaped as in
  JSON. The guest console is printed verbatim, because that is the purpose of a console.
- **`kiln run` also serves the API**, from the process attached to the terminal, so that other
  commands can reach the VM. If there is nowhere to put the VM directory, the VM runs without one.
- **A name collision is an error**, and generated names are random. A VM can be referred to by a
  prefix of its name.
- **`kiln-unix-socket` creates both sockets of a VM.** It replaces any socket left behind by a
  killed process, and exposes a socket path only once the socket accepts connections.

**Open.** Attaching to the console of a background VM, requesting a guest shutdown and limiting the
size of `console.log` follow later.
