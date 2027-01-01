# Writing a device

This guide describes the parts of a new virtio device in Kiln. The example is
[`kiln-entropy`](../crates/kiln-entropy), a complete device with 56 lines of code in one file, plus
its tests. The guide assumes knowledge of Rust and of virtqueues, which the
[README of `kiln-virtio`](../crates/kiln-virtio/README.md#background-virtio) introduces.

## What a device does not contain

`kiln-virtio` and `kiln-vmm` provide the following for every device:

- the PCI function, the common registers and the negotiation of features;
- the validation of queues and descriptor chains, and event indexes and indirect descriptors;
- the worker thread, and stopping the device for a reset, a pause, a snapshot or a fork;
- the saved state: the PCI slot, the registers and the position of each queue;
- the status bit `DEVICE_NEEDS_RESET` after a protocol violation.

A device consists of its type, its queues, its registers and the processing of its requests.

## The device crate

Each device is a crate that depends on `kiln-virtio` and not on `kiln-vmm`.

1. **Add the type** to `DeviceKind` in
   [`device.rs`](../crates/kiln-virtio/src/device.rs). The compiler then requires its virtio device
   ID, its PCI class, its name for log messages, and whether its registers may change after a
   restore.
2. **Implement `Device`.** Four methods are always necessary:

   ```rust,ignore
   impl Device for Entropy {
       fn kind(&self) -> DeviceKind {
           DeviceKind::Entropy
       }

       fn queue_sizes(&self) -> &[u16] {
           &[QUEUE_SIZE]
       }

       fn runner(&self) -> &SessionRunner {
           &self.runner
       }

       fn start(&self, session: Session) -> io::Result<()> {
           self.runner
               .start_answering(self.kind(), session, REQUESTS_AT_ONCE, answer)
       }
   }
   ```

   The other methods have defaults for a device without features, registers and state.
3. **Process the requests.** The choice depends on the device:

   | Device | Start with | Example |
   |---|---|---|
   | Answers each request at once | `SessionRunner::start_answering` and a function from a chain to the number of written bytes | `kiln-entropy`, `kiln-memory-hotplug` |
   | Waits for files, sockets or io_uring | `SessionRunner::start` and a `Task` of its own | `kiln-vsock`, `kiln-balloon` |
   | Has a task for each queue or group of queues | `SessionRunner::start_each` or `start_groups` | `kiln-block`, `kiln-net` |

A device can also run in a process of its own, in any language, as a [vhost-user back
end](vhost-user.md). Kiln then needs no new code.

The code of a device follows these rules:

- **The guest is hostile.** Lengths and addresses come from `Chain`, which has validated them. The
  device validates everything else, and copies a value before it checks the value.
- **Work is bounded.** A task processes a limited number of requests before other tasks run, and a
  request causes a limited amount of work and memory.
- **A task never blocks.** It shares its worker with other devices.
- **A protocol violation is an error, not a panic.** `start_answering` reports it to the driver, and
  ignores the driver until the driver resets the device.
- **A session starts completely or not at all.** If `start` returns an error, the device must be as
  before the call. After a shortage, such as too many open files, the front end [repeats the call
  later](decisions/0272-devices-without-host-resources.md).
- **Files are created in the constructor.** `start` runs in a vCPU thread, whose system call filter
  permits no new files. A new system call or ioctl in a task needs an entry in
  [`kiln-confinement`](../crates/kiln-confinement/README.md).

## Tests

1. **Unit tests** use `DeviceUnderTest` (feature `driver` of `kiln-virtio`). This driver puts
   requests into the queues of the device, and reads the responses.
   [`tests.rs` of `kiln-entropy`](../crates/kiln-entropy/src/tests.rs) covers a normal request, the
   limits, many requests, and a driver that violates the protocol.
   `DeviceUnderTest::resume_after_shortages` checks that a device continues after starts that failed
   at each of its event sources.
2. **A fuzz target** runs arbitrary actions of a driver, including stops and restores. It needs a
   function such as [`fuzz/src/entropy.rs`](../fuzz/src/entropy.rs), which supplies almost valid
   requests, and its registration in `fuzz/Cargo.toml`, `fuzz/fuzz_targets`, `fuzz/src/lib.rs` and
   `fuzz/src/tests.rs`.
3. **A test with a Linux guest** belongs in `crates/kiln-vmm/tests/linux_guests`. It covers the
   device after a boot, a restore and a fork.

## The device in a VM

[`virtio_devices.rs`](../crates/kiln-vmm/src/machine/virtio_devices.rs) creates all devices. The
entropy device takes two lines there, because every VM has one and it has no settings:

```rust,ignore
let entropy = Entropy::new(assembly.workers.next()?);
assembly.add(entropy, DeviceSubject::Other);
```

A device with settings has a method of `DeviceAssembly` in its own file under
[`virtio_devices/`](../crates/kiln-vmm/src/machine/virtio_devices). The method takes the device's
part of the spec and the open files, and keeps a handle in `IoDevices` or `MemoryDevices` if the
host side needs one. `add` puts the device into the next PCI slot.

**The order of the devices is part of the snapshot format.** A restore creates the devices from the
spec and pairs them with the saved states in this order. A new type of device therefore goes to the
end of `of_spec`, and must be absent from a spec that does not contain it.

## Settings, metrics and API

A device with settings needs changes in further places. The tests in the last column fail if one is
missing.

| Part | Place | Test |
|---|---|---|
| Spec | a type such as [`BalloonSpec`](../crates/kiln-spec/src/balloon.rs), a field of `VmSpec`, and its validation | `toml_and_json_are_equivalent` in `kiln-spec` |
| Files from the client | `DeviceFiles` in [`host_files.rs`](../crates/kiln-vmm/src/machine/host_files.rs), because a forked child cannot open files | the tests of forks |
| Generated schemas and SDK types | `kiln config schema`, `kiln config openapi` and the generators of the SDKs | the document tests of `kiln-spec` and `kiln-api`, and the tests of the SDKs |
| Feature name for clients | [`features.rs`](../crates/kiln-api/src/features.rs) and [INTERFACE.md](INTERFACE.md#features) | the comparison of both in `kiln-api` |
| Change of a running VM | [`live_changes.rs`](../crates/kiln-api/src/live_changes.rs), a route, and [api.md](api.md) | `every_request_is_documented_and_no_other` |
| Metrics | [`device_metrics.rs`](../crates/kiln-command-line/src/one_vm/metrics/device_metrics.rs) and [metrics.md](metrics.md) | the tests of the metrics |
| Errors | [`kiln-error-codes`](../crates/kiln-error-codes/src/lib.rs) and [errors.md](errors.md) | the comparison of both |
| Documentation | the README of the crate, and a row in [FEATURES.md](FEATURES.md) | `crate_readmes` in `xtask` |

Most devices need only a part of this table. A setting without a use case is not added, because each
setting is a promise in the spec, the API, three generated SDKs and the snapshot format.
