# 0134: Device framework

**Context.** A new device must not take the boilerplate that it takes in Cloud Hypervisor (its
issues 7635 and 7701). In Kiln, the crate `kiln-virtio` already owned the PCI transport, the queues,
the saved state and the threads. Three kinds of repetition remained:

- All seven devices implemented the stop and its cancellation with the same six lines.
- The entropy device and the memory hotplug device had the same task, except for one function.
- `kiln-vmm` created all devices in one function of 82 lines. A second function mapped the position
  of a device back to the spec, to name a disk or a network card in the error of a restore.

**Choice.** The existing traits are extended. There is no new crate and no macro.

- **`Device` has defaults** for features, registers and the stop. A device supplies its
  `SessionRunner` instead.
- **`SessionRunner::start_answering` runs a function for each request.** It covers devices that
  answer each request at once. The task handles notifications, batches and protocol violations.
- **`DeviceAssembly` in `kiln-vmm` creates the devices**, with one method and one file for each
  kind. A device carries the part of the spec to which it belongs, so no code depends on its
  position.
- **`kiln-entropy` is the example.** Every VM contains it, so its tests and its fuzz target also
  test the example. `docs/writing-a-device.md` describes all parts of a device.

**Evidence.** Lines of code without comments, blank lines and tests:

| | Before | After |
|---|---:|---:|
| `kiln-entropy` | 118 | 56 |
| `lib.rs` and `task.rs` of `kiln-memory-hotplug` | 172 | 104 |

The same count for the entropy devices of the other VMMs:

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---:|---:|---:|
| Code of the device | 56 lines in 1 file | 463 lines in 5 files | 272 lines in 1 file |
| Other Rust files of the VMM that name it | 2 | 13 | 8 |

The comparison is not exact, because the other two devices have settings: a rate limiter in
Firecracker, and the path of the source in Cloud Hypervisor. The entropy device of Kiln has none. A
device with settings also touches the spec, the API description and the SDKs in Kiln.

**Rejected.**

- *A declaration of spec, API, metrics and fuzz target in one place*, for example with a macro. The
  spec types belong to `kiln-spec`, which clients use without the VMM, and the API to `kiln-api`. A
  single declaration would need a crate that depends on both sides, or generated code that is harder
  to read than the lines it replaces. Tests compare the parts instead, and fail if one is missing.
- *A registry in which device crates register themselves.* The order of the devices is part of the
  snapshot format, so it is explicit in one function.
- *An artificial example device.* It would have to be tested and maintained, but no guest would use
  it.

**Consequences.** The snapshot format and the order of the devices are unchanged. The PCI slot of a
device is still assigned by the board. Hotplug can use the same methods to create a
single device.
