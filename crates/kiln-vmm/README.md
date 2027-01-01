# kiln-vmm

VM assembly and lifecycle: boot, pause, snapshot, restore and fork.

**Used by** [`kiln-command-line`](../kiln-command-line/README.md), which runs one VM in each process
· **Linux on x86-64 and aarch64** · **`unsafe`** only for forks

## The problem

The other crates provide parts: memory, vCPUs, devices, a snapshot format. A machine is more than
the sum of them. It must start in milliseconds, stop at a consistent point although several threads
change it, and continue elsewhere without a difference that the guest could notice.

This crate owns that order of events. Its medians, compared with those of the other VMMs, are:

| Operation | Kiln | Firecracker | Cloud Hypervisor |
|---|---:|---:|---:|
| VMM start until the guest starts | **4.2 ms** | 15.2 ms | 19.3 ms |
| Restore until the guest runs | **1.5 ms** | 2.6 ms | 4.6 ms |
| Pause of the guest during a snapshot | **5.9 ms** | 461.1 ms | 219.9 ms |
| Memory overhead of the VMM | **1.3 MiB** | 4.8 MiB | 9.9 MiB |

(30 runs of each VMM, interleaved, with a guest of 512 MiB on an AWS `m7i.metal-24xl` server with an
Intel Xeon Platinum 8488C: [results](../../docs/benchmarks/aws-intel.md). Kiln 1.0.0,
Firecracker 1.19.0 and Cloud Hypervisor 55.0.)

## Background

**vCPU threads.** With KVM, a guest CPU is a thread of the VMM. The thread calls `ioctl(KVM_RUN)`,
and the kernel executes guest code until something requires the VMM, such as an access to a device
register. To pause a guest, the VMM interrupts these threads with a signal.

**Device threads.** Devices work independently of the vCPUs. A disk request can still be in progress
when all vCPUs are paused, and its completion writes to the guest memory and raises an interrupt. A
paused machine is therefore not yet a machine that can be saved.

**The state of a machine** consists of the registers of each vCPU, the interrupt controllers, the
clocks, the registers and queue positions of each device, and the memory. The memory is by far the
largest part: without it, the state of a machine with two vCPUs, three disks and a network card has
a size of 46 KB.

**`fork`** creates a copy of a process that shares all memory with the original until one of them
writes to a page. The copy has only one thread, the one that called `fork`. All other threads, and
the KVM state of the vCPUs, are missing in it.

**Confinement.** Kiln limits each thread to the system calls that it needs before the guest runs
([`kiln-confinement`](../kiln-confinement/README.md)). After that, no thread can open a file. This
rule shapes many interfaces of this crate.

## How it works

### Threads

```mermaid
flowchart LR
    subgraph process["VM process"]
        control["control thread<br>owns the Vm"]
        vcpus["vCPU threads<br>run the guest"]
        workers["workers<br>device queues"]
        console["console thread"]
        loader["loader thread<br>boot files, snapshots"]
        pager["pager thread<br>missing memory"]
    end
    control -->|requests| vcpus
    control -->|requests| workers
    control -->|requests| loader
    vcpus -.->|events| control
    workers -.->|events| control
    loader -.->|events| control
    pager -.->|events| control
```

The control thread is the only owner of the machine. The other threads send it events, such as a
power-off or a completed snapshot, and never change the state of the VM themselves. The pager exists
only while memory of a restored guest is missing.

### States as types

Invalid operations do not compile, because each state of a machine is a separate type:

```mermaid
stateDiagram-v2
    [*] --> PausedMachine: new
    PausedMachine --> RunningMachine: resume
    RunningMachine --> PausedMachine: pause
    PausedMachine --> RestingMachine: rest
    RestingMachine --> PausedMachine: wake
    [*] --> RestingMachine: restore
    PausedMachine --> StoppedMachine: turn off
    StoppedMachine --> PausedMachine: turn on
```

- **`RunningMachine`**: the vCPUs run. The only way to stop them is `pause`.
- **`PausedMachine`**: no vCPU runs, but the devices still complete their requests.
- **`RestingMachine`**: the devices have completed all requests as well. Only this type has a method
  that returns the machine state, so no caller can save an inconsistent machine.
- **`StoppedMachine`**: the machine is powered off. It keeps its open files, because the confined
  process could not open them again for the next start.

The API and the command line receive their operations at run time, so a type cannot restrict them.
For these callers, `Vm` contains one of the machines above and refuses invalid actions with an
error.

### Start

Two threads work in parallel, because the load of the kernel would otherwise dominate the start:

```mermaid
sequenceDiagram
    participant M as main thread
    participant L as loader thread
    participant V as vCPU thread
    M->>L: start with the boot files
    par
        M->>M: open files, create devices and vCPUs
    and
        L->>L: check the kernel, find its entry point
    end
    L-->>M: entry point
    M->>L: continue
    L->>L: write tables and arguments, withhold the images
    L->>L: confine itself
    L-->>M: ready
    M->>V: run
    par
        V->>V: boot; an access to a missing page waits
    and
        L->>L: load the images
    end
```

- **The guest starts before its kernel is completely loaded.** A vCPU that accesses a missing page
  waits for the loader ([decision 0031](../../docs/decisions/0031-start-before-all-is-loaded.md)).
- **Slow system calls overlap with other work.** The first change of a memory slot often waits for
  2 ms, and each new thread installs a seccomp filter for 0.4 ms. Kiln therefore starts the threads
  early, and changes the memory slots last ([decision
  0150](../../docs/decisions/0150-waits-during-a-vm-start.md)).
- **A client does not wait for the loader.** If the VM is created by a request, the main thread
  checks the kernel, and the loader starts after the response ([decision
  0205](../../docs/decisions/0205-kernel-check-on-the-control-thread.md)).
- **A process that waits for a request prepares.** The empty VM, the first vCPU, the threads and a
  socket for vsock do not depend on the spec, so `kiln serve` creates them in advance ([decision
  0071](../../docs/decisions/0071-a-server-makes-ready-what-every-vm-needs.md), [decision
  0207](../../docs/decisions/0207-less-work-before-the-create-response.md)). For a migration, it
  also adds the RAM before the guest is paused ([decision
  0179](../../docs/decisions/0179-vm-creation-before-the-migration-pause.md)). The API socket is
  open during this work ([decision
  0217](../../docs/decisions/0217-api-socket-before-the-preparation.md)).
- **The loader and the first vCPU of a restored guest use different CPUs.** Otherwise, the guest
  waits for the thread that reads its working set ([decision
  0218](../../docs/decisions/0218-loader-placement-after-a-restore.md)).
- **The loader closes the networks at the end.** The kernel needs tens of milliseconds each to close
  a tap device, firewall rules and a VM. The loader closes the first two while the main thread closes
  the VM (`loader/late_files.rs`).
- **Creation reports all errors.** A missing file or an invalid value makes the creation fail, not
  the later start ([decision
  0095](../../docs/decisions/0095-work-deferred-until-after-the-create-response.md)).
- **A server answers before it creates the devices.** The files are open and valid at that time, so
  only a limit of the host can prevent the start ([decision
  0168](../../docs/decisions/0168-assembly-after-the-create-response.md)).

### Snapshot

The guest is paused only for the part that must be consistent:

```text
guest     ──── runs ─────────────┤ paused ├──────── runs ────────────
memory    ▓▓▓ copy ▓▓ again ▓▓▓▓▓│▓ rest ▓│
state                            │▓▓▓▓▓▓▓▓│
disks                            │ freeze │▓▓▓▓▓▓▓▓ copy ▓▓▓▓▓▓▓▓▓▓
files                                      ▓▓▓▓▓▓▓▓ synchronize ▓▓▓▓
```

1. The loader thread copies the memory while the guest runs. KVM logs the pages that the guest
   writes in the meantime, and the next pass copies these again ([decision
   0107](../../docs/decisions/0107-live-memory-copy-for-snapshots.md)).
2. The machine is brought to rest. The state and the remaining pages are written.
3. The guest resumes. A write to a disk sector that has not been copied yet waits for the copy of
   that sector ([decision 0106](../../docs/decisions/0106-disk-copy-during-guest-execution.md)).

macOS can map the whole memory a second time as a copy-on-write copy. The order is therefore
different: the machine comes to rest, the memory is copied in this way, and the guest resumes. Kiln then copies the disks, and writes the copy of the memory last ([decision
0267](../../docs/decisions/0267-snapshots-on-macos.md)).

The client opens the files of the snapshot, and passes them to the process ([decision
0050](../../docs/decisions/0050-who-opens-the-files-of-a-snapshot.md)). It can also pass one pipe or
socket for the whole snapshot. In this case, the guest is paused until the transfer is complete,
because a stream has a fixed order.

### Restore

A restore creates a `RestingMachine` from a saved state, with the same code that creates a new
machine. Only the source of the state differs. The memory has one of three sources:

| Source | Loading of a page |
|---|---|
| Files | The files are mapped as guest memory, and the host reads each page on access |
| Memory server | The pager thread requests each block on access |
| Stream | All memory is read before the restore returns |

The files and the server are also read completely before the guest runs if the VM has [reserved huge
pages or prefaulting](../../docs/memory.md#restores).

If the snapshot contains a working set, the loader reads these pages ahead of the guest. The clocks
of the guest stop until it runs, and are then set together.

### Fork

`Vm::fork` brings the machine to rest, reads its state, and calls `fork` once for each child. Each
child then creates a machine from this state, as in a restore, but keeps the guest memory of the
process. The parent resumes. An idle child has 0.4 MiB of private memory. The function is `unsafe`,
because the program must use an allocator that supports forks, and must not start or end a thread in
the meantime.

The file servers, their starter and the ring server are forks too, but `Vm::new` and `Vm::restore`
are safe. In a program with several threads, they return an error until the program has called
`allow_forks_with_threads`, which is `unsafe` for the same reason
([0232](../../docs/decisions/0232-forks-of-a-program-with-threads.md)).

On macOS, a process that was forked from that of a VM cannot create a VM. Another process, the
helper, therefore forks the children. The VM process forks the helper before it uses the hypervisor,
and later sends it copy-on-write copies of the memory, the state and the files. A program must
register the main function of the children with `set_main_of_children`
([0267](../../docs/decisions/0267-snapshots-on-macos.md)).

Children need new network devices, sockets and overlays. The client creates and passes these,
because neither the parent nor a child can open files.

## Failures

- **Hostile guest.** All guest input is handled by the device crates and is validated there. This
  crate sees only the result: a guest that powers off, reboots, panics or causes a triple fault
  produces an event, and the VM stops or reboots as its spec requests.
- **Damaged snapshot.** The state in a snapshot is untrusted. The number of vCPUs, the memory size
  and each device are compared with the spec, and a mismatch makes the restore fail.
- **Device without progress.** If a device does not complete its requests in time, for example
  because a network disk hangs, the snapshot fails with KILN-E0903, and the guest continues.
- **Failed snapshot.** The VM is unchanged. The changes since the previous snapshot remain known, so
  that the next incremental snapshot is still complete.
- **Failed migration.** The guest continues on the source. The destination removes the overlays that
  it has received.
- **Lost memory.** If a snapshot file is truncated or a memory server fails while a guest depends on
  it, the VM stops. The pager withholds the affected pages until no vCPU can run, so the guest never
  reads incorrect data.
- **vCPU or device that waits for a memory server.** A VM that is to stop does not need the missing
  memory. After 5 s, this memory therefore counts as lost, and the pager releases it. The devices
  come to rest, the overlays receive the writes of the guest, and the VM can be started again.
- **vCPU that does not stop for another reason.** After 7 s, the pause fails, and the VM is dropped.
  The devices and the overlays do not depend on the vCPU, so the overlays are completed first.

## Comparison

| | Kiln | Firecracker 1.19 | Cloud Hypervisor 55 |
|---|---|---|---|
| States of a VM | Types, checked by the compiler | An enum | An enum with a table of valid transitions |
| Start of the guest | Before the kernel is completely loaded | After the load | After the load |
| Reboot | The machine is reset, in the same process | The process ends | The machine is dropped and created again |
| Guest during a snapshot | Paused for the last pages and the state | Must be paused | Must be paused |
| Files of a snapshot | Opened by the client | Opened by the VMM | Opened by the VMM |
| Fork of a running VM | Yes | No | No |

Cloud Hypervisor also supports experimental postcopy migration.
Its `device_manager.rs` creates all devices in one file of 6,956 lines, for all of its
architectures. The equivalent in Kiln is split among `machine/assembly.rs`,
`machine/virtio_devices.rs` with a file for each kind of device, `machine/memory_devices.rs` and
`machine/board.rs`.

## Files

| Path | Contents |
|---|---|
| `src/lifecycle.rs`, `src/lifecycle/` | `Vm`: the states, actions and events, and one file for each operation on a running VM |
| `src/machine.rs`, `machine/parts.rs` | The machine types, and the parts besides the vCPUs |
| `src/machine/planned.rs` | The creation from a spec, in two steps |
| `src/machine/resting.rs`, `resting/restoring.rs`, `state.rs` | The machine at rest, its creation from a saved state, and the serializable state |
| `src/machine/x86_64.rs`, `x86_64/`, `aarch64.rs`, `aarch64/` | The parts that depend on the architecture: platform devices, firmware tables, processors and clocks |
| `src/machine/assembly.rs`, `board.rs`, `virtio_devices.rs`, `virtio_devices/`, `memory_devices.rs`, `shares.rs` | The creation of the devices, and their connection to the guest |
| `src/machine/loader.rs`, `loader/`, `pager.rs`, `working_set.rs` | The threads that fill the guest memory, and the repair of huge pages after a fork |
| `src/machine/live_copy.rs`, `saving.rs`, `memory_changes.rs` | The machine during a snapshot |
| `src/machine/forking.rs`, `forking/` | The fork of a machine: `linux.rs` forks this process, and `macos.rs` uses a helper |
| `src/machine/hotplug.rs`, `hotplug/`, `board/hotplug.rs`, `pmem_files.rs` | Devices that are added and removed while the VM runs |
| `src/machine/processor_hotplug.rs` | vCPUs that the guest receives and releases while the VM runs |
| `src/lifecycle/debugging.rs`, `debugging/`, `src/machine/debugging.rs` | The session of a debugger, and its access to the machine |
| `src/lifecycle/begun_pause.rs`, `src/vcpus/begun_pause.rs` | Pauses that wait for a memory server while the control thread serves its clients |
| `src/lifecycle/deadline.rs` | The deadline of a VM |
| `src/linux.rs`, `linux/`, `src/macos.rs`, `macos/` | The parts that depend on the host system: the hypervisor, the timers of a deadline, and some system calls |
| `src/snapshot.rs`, `src/snapshot/` | The snapshot files and streams, crash dumps, chains of snapshots, and their merge |
| `src/migration.rs`, `src/migration/`, `src/machine/handover.rs` | Both sides of a live migration |
| `src/vcpus.rs`, `src/vcpus/` | The vCPU threads |
| `src/vcpus/thread/requests.rs`, `running.rs` | Both sides of the requests to a vCPU thread, and with them the pause of its vCPU |
| `src/console.rs`, `src/console/` | The console thread and its clients |
| `src/events.rs` | The events from all threads to the control thread |
| `src/synchronization.rs` | The primitives for shared state, which the concurrency models replace |
| `src/disk_images.rs`, `disk_layers.rs`, `regular_files.rs` | Conversions of disk images and merges of layers without a VM, and the safe opening of files |
| `src/prepared_threads.rs`, `open_files.rs` | Threads that start before the VM, and the file descriptors of the process |

**Tests.** Unit tests are in the files that they test. The tests in `tests/linux_guests` boot Linux
on the lab host: they pause, save, move, restore and fork guests under load, and compare the
results. `tests/snapshots` contains snapshots of released versions, which every later version must
be able to restore. Two fuzz targets cover this crate: `machine_state` restores modified states, and
`snapshot` reads modified files. `tests/events_model.rs` checks with
[loom](https://github.com/tokio-rs/loom) that the control thread never sleeps while there is an
event, and `tests/vcpu_pause_model.rs` that no vCPU runs after its pause has been reported.

**Decisions.** [0021](../../docs/decisions/0021-a-machine-from-a-spec.md) and
[0023](../../docs/decisions/0023-the-life-of-a-vm.md) (creation and lifecycle),
[0011](../../docs/decisions/0011-interrupting-vcpus.md) and
[0174](../../docs/decisions/0174-spin-before-the-wait-for-a-paused-vcpu.md) (interruption of vCPUs),
[0031](../../docs/decisions/0031-start-before-all-is-loaded.md) and
[0095](../../docs/decisions/0095-work-deferred-until-after-the-create-response.md) and
[0168](../../docs/decisions/0168-assembly-after-the-create-response.md) (start),
[0048](../../docs/decisions/0048-the-snapshot-format.md) to
[0056](../../docs/decisions/0056-how-a-guest-learns-that-it-is-a-copy.md) (snapshot and restore),
[0058](../../docs/decisions/0058-a-forked-vm-is-a-forked-process.md) to
[0067](../../docs/decisions/0067-who-makes-what-a-child-has.md) and
[0172](../../docs/decisions/0172-repair-of-huge-pages-after-a-fork.md) (fork),
[0072](../../docs/decisions/0072-devices-that-do-not-come-to-rest.md) (devices without progress),
[0106](../../docs/decisions/0106-disk-copy-during-guest-execution.md) and
[0107](../../docs/decisions/0107-live-memory-copy-for-snapshots.md) (snapshots of a running guest),
[0254](../../docs/decisions/0254-migration-of-persistent-overlays.md) (overlays in a migration),
[0262](../../docs/decisions/0262-unchanged-hotplug-memory-during-a-migration.md) (hotplug
memory in a migration),
[0173](../../docs/decisions/0173-incremental-snapshots-on-cloud-volumes.md) (snapshots on cloud
volumes), [0112](../../docs/decisions/0112-architecture-specific-modules.md) (architecture-specific
modules), [0115](../../docs/decisions/0115-aarch64-machine.md) (devices of the aarch64 machine),
[0227](../../docs/decisions/0227-vm-deadlines.md) (deadlines),
[0231](../../docs/decisions/0231-snapshots-with-disks-as-open-files.md) (disks from open files),
[0235](../../docs/decisions/0235-pauses-that-wait-for-memory.md) (pauses that wait for memory).
