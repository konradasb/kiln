# 0103: Graceful shutdown on signals

**Context.** Every process with a VM killed it at once on `SIGTERM`. A guest then lost the data that
it had not flushed. A service manager sends `SIGTERM` for an orderly shutdown, and the systemd unit
in [operations.md](../operations.md#systemd) needed two `ExecStop` commands to get one. Firecracker
and Cloud Hypervisor also end a VM at once.

**Choice.**

- **`SIGTERM`, `SIGINT` and `SIGHUP` press the ACPI power button** of a running guest. The process
  exits once the guest has powered off.
- **The VM is killed** on a second signal, on `SIGQUIT`, or after a time limit. A VM that is paused,
  or that has not started, is killed at once: its guest cannot react to the button.
- **The limit is a field of the spec**, `lifecycle.shutdown_timeout_ms`, so it applies to every
  command that runs a VM, and to clones and restored VMs. The default is 10 s, as in `docker stop`.
  `kiln stop` uses the same limit unless `--timeout` is given.
- **The rule is the same for `run`, `serve`, `jail`, background VMs and clones.** At the shutdown of
  the host, background VMs therefore shut down as well.
- **The helper processes of a VM survive the signal**, because they inherit the blocked signals.
  Terminals and service managers signal the whole process group or control group, and a guest needs
  its shared directories and its network until it has powered off.
- **A failed write to standard error is ignored.** After `SIGHUP` the terminal is gone, and
  `eprintln!` would end the process with a panic.

**Alternatives.**

- *No limit, and leave it to the service manager.* Many small guests ignore the power button. Each of
  them would delay the shutdown of the host by the 90 s that systemd waits.
- *A flag of `kiln run`.* It would not reach a VM that a client creates over the API.
- *Resume a paused VM to shut it down.* Someone paused the VM on purpose, for example as a template.
