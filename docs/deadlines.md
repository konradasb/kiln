# Deadlines

A VM can have a deadline. When it passes, Kiln pauses or kills the VM, unless a client has extended
the deadline before. The process of the VM enforces the deadline itself, so it also takes effect if
the program that controls the VM has crashed, or if the host has lost its network.

```console
$ kiln run --detach --name web -f vm.toml \
    --set 'lifecycle.deadline={"after_ms":30000,"action":"pause"}'
$ kiln update web --set 'lifecycle.deadline={"after_ms":30000,"action":"pause"}'
```

The second command extends the deadline: the 30 s begin again.

## Configuration

| Field of `lifecycle.deadline` | Value |
|---|---|
| `after_ms` | The time until the deadline, in milliseconds. It must not be 0 |
| `action` | `pause` or `stop` |

- **`pause`** halts the vCPUs. The guest keeps its memory, and can continue later.
- **`stop`** kills the VM without asking the guest, like `kiln stop --force`. The guest loses its
  memory.

The time is relative, so the clocks of the client and of the host can differ. It counts from the
creation of the VM, and includes the time during which the host is suspended. It continues while the
VM is paused or stopped, and during a snapshot.

`kiln inspect` shows the remaining time in `deadline.time_left_ms`, which is 0 after the deadline.

## Changing a deadline

A change of the deadline counts from the time at which Kiln handles the request:

| Command | Effect |
|---|---|
| `kiln update web --set 'lifecycle.deadline={"after_ms":30000,"action":"pause"}'` | Sets, extends or shortens the deadline |
| `kiln update web --set 'lifecycle.deadline={}'` | Removes the deadline |

- **The VM can be in any state**, also stopped.
- **The deadline is the last change of a request.** If another change in the same request fails, the
  deadline stays as it was.

Clients of the API send the same document:

```sh
curl --unix-socket vm.sock -X PATCH http://kiln/v1/vms/web --data-binary '{
  "lifecycle": { "deadline": { "after_ms": 30000, "action": "pause" } }
}'
```

## After the deadline

Clients that follow the [events](api.md#events) receive `deadline-passed`, and then `paused` or
`stopped`. The stop reason is `deadline`.

Until a client extends or removes the deadline, the VM cannot run: `start`, `resume` and `fork` fail
with [`KILN-E0316`](errors.md#kiln-e0316). A snapshot is still possible. A late extension does not
resume the VM. The client must do this itself:

```sh
kiln update web --set 'lifecycle.deadline={"after_ms":30000,"action":"pause"}'
kiln resume web
```

`kiln start` of a stopped background VM starts a new process, so the full time is available again.

**If the process cannot react**, for example because it waits for storage that no longer answers,
the kernel of the host kills it 10 s after the deadline. `kiln ps` then shows the VM as stopped with
the reason `failed`.

## Maximum lifetime of a VM

A deadline that no client extends limits the lifetime of a VM. This VM is killed after one hour:

```sh
kiln run --detach --name job -f vm.toml \
  --set 'lifecycle.deadline={"after_ms":3600000,"action":"stop"}'
```

The limit is not a restriction for clients of the API, which can change it.

## Fencing

A program that moves workloads between hosts must not start a workload a second time while the
first VM may still run. If a host is unreachable, the program cannot find out. A deadline solves
this: an agent on each host extends the deadlines of its VMs only as long as it holds a lease from
the control plane. After the loss of the host, the control plane waits until the deadline has
certainly passed.

- **Compute `after_ms` from the remaining time of the lease**, immediately before the request. A
  fixed time would exceed the lease.
- **Add at least 10 s to the time that the control plane waits**, because a process that cannot
  react is killed only then.
- **Avoid delays between the agent and Kiln.** The time counts from the handling of the request.
  An extension that is delayed in a network, but arrives before the current deadline, extends the
  deadline for longer than intended. Run the agent on the host of the VM.
- **Do not extend a deadline that has passed** before the host holds the lease again. Another host
  may run the workload.

**A deadline does not replace a reservation of shared storage.** Writes that Kiln passed to the
kernel of the host before the deadline can still reach the storage later. If two hosts can write to
the same volume, the storage must also reject writes of the previous owner.

## Copies of a VM

| Copy | Deadline |
|---|---|
| [Restored](snapshots.md#restore) VM | The time and the action in the snapshot. The full time counts from the restore |
| Child of a [fork](forks.md) | The time and the action of the parent. The full time counts from the fork |
| [Migrated](migration.md) VM | The remaining time |

`--set` of `kiln snapshot restore` and `kiln migrate` gives a copy another deadline, or none with
`--set 'lifecycle.deadline={}'`.

## Limits

- **The migrated time does not include the handover.** The remaining time at the destination is that
  at the pause of the source. An extension during the handover does not reach the destination.
- **After a suspension of the host**, the guest can run for a short time if the deadline passed in
  the meantime, until the process reacts.
- **In a container, run Kiln with an init process**, as with `docker run --init`. The kernel does
  not let a timer kill the first process of a PID namespace, so the limit of 10 s would have no
  effect. The deadline itself does not depend on this.
- **Memory servers on aarch64.** KVM cannot interrupt a vCPU that waits for missing memory. If the
  [memory server](memory-server-protocol.md) does not provide this memory within 5 s after the
  deadline, the missing memory counts as lost. With the action `pause`, the VM then stops with the
  reason `failed`. It can be started again, but not resumed.

## Related decisions

- [0227](decisions/0227-vm-deadlines.md): VM deadlines
