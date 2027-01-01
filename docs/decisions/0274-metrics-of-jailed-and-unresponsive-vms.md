# 0274: Metrics of jailed and unresponsive VMs

**Context.** `kiln metrics` finds VMs through the runtime directory. A VM in `kiln jail` or in a
foreground `kiln serve` is not there, although [the threat model](../threat-model.md) requires a jail
for untrusted guests. An operator could only request `GET /v1/metrics` from each API socket and join
the results. Such a file is invalid if a family of metrics appears twice, and a compromised process
could describe other VMs in it, or make the node exporter refuse the metrics of the whole host.

A process that did not respond disappeared from the metrics like a removed VM. `kiln metrics` only
printed a warning. No alert rule could detect such a VM.

**Choice.**

- **`kiln metrics --socket NAME=PATH` adds the VM at an API socket.** The output is merged and
  filtered like that of background VMs: samples for another VM than `NAME` are removed.
- **The caller gives the name.** The answer of the process is untrusted, so its name is too. If the
  VM has another name in its spec, `kiln metrics` prints a warning, and the VM has no metrics but
  the next one.
- **`kiln_vm_process_responding` is 1 if the process has answered, and 0 if it exists but has not.**
  `kiln metrics` writes this metric, because the process cannot report it. An unresponsive VM has no
  other metrics: its last state may be wrong.
- **A socket that refuses connections belongs to a killed process,** because a process that ends by
  itself removes its socket. The VM then has the state `stopped` and the reason `failed`, like a
  background VM whose process was killed.
- **A missing socket, or a process without a VM, adds nothing.** Neither is an error, because a
  service can start or stop at any time. One service must not prevent the metrics of the others.

**Rejected.**

- *A search for the jails.* Kiln keeps no list of them, and their directories are the choice of the
  operator.
- *An entry for each jailed VM in the runtime directory.* The jailed process cannot remove it, so
  every `kill -9` would leave one, and `kiln rm` would offer to remove a VM that systemd manages.
- *Only an alert on a failed run of `kiln metrics`.* One unresponsive VM would then hide the metrics
  of all VMs of the host.

**Consequences.**

- An unresponsive process delays the output by up to 4 s, and one behind `--socket` by another 4 s.
  The sum is below 10 s, the default time limit of Prometheus for a scrape.
- `GET /v1/metrics` and `kiln expose` do not have the new metric. Prometheus has `up` for them.
