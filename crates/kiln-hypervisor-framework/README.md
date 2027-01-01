# kiln-hypervisor-framework

Backend of `kiln-hypervisor` for Hypervisor.framework of macOS.

**Runs in** the VM process, mainly on the vCPU threads · **Works on** macOS 26, Apple silicon ·
**Uses `unsafe`** for the calls of the framework, and for the memory of the guest

`kiln run` uses this backend on a Mac:

```bash
cargo run -p kiln -- run --kernel .lab/guest/Image-aarch64 \
  --disk path=.lab/guest/rootfs-aarch64.ext4,read_only=true --extra-arguments=init=/bin/sh
```

Cargo signs the program for this, see [Tests](#tests). A [sandbox
profile](../kiln-confinement/README.md#macos) confines the process of the VM. Decision
[0261](../../docs/decisions/0261-hypervisor-independent-core.md) lists the features that require
Linux.

## The problem

A Mac has no KVM. macOS offers the virtualization support of its processor through a library,
Hypervisor.framework. The library does less than KVM, and has other rules. This crate hides the
differences behind the traits of [`kiln-hypervisor`](../kiln-hypervisor/README.md), so the devices
and the machine of Kiln do not have to know which hypervisor runs them.

A read from a device costs the guest 0.94 µs on an Apple M4, from the instruction until the guest
continues, without the time in the device. (Median of 30 VMs with 196,608 reads each, release
build.)

## Background: Hypervisor.framework

| | KVM | Hypervisor.framework |
|---|---|---|
| Interface | files and `ioctl` | functions of a library |
| VMs per process | any number | one |
| vCPU | any thread can create it | belongs to the thread that creates it |
| Interrupt controller | GICv3 with an ITS | GICv3 with a GICv2m frame |
| Virtual timer, idle vCPU | in the kernel | in the kernel |
| Start of vCPUs, power-off (PSCI) | in the kernel | left to the VMM |
| Failed access that the processor does not describe | an exit on request | an exit |
| Unknown system register | exception in the guest | mostly an exception in the guest, sometimes an exit |
| Guest pages | the page size of the host | 16 KiB, or 4 KiB from macOS 26 |
| Permission | access to `/dev/kvm` | a signature with an entitlement |

*PSCI* is the firmware interface through which a guest starts its vCPUs and powers off. A *GICv2m
frame* is a register that turns a message of a PCI device into a shared interrupt. The content of
the message is the number of the interrupt. An *ITS* does the same with tables in guest memory.

## How it works

```text
   control thread                     vCPU thread
   ──────────────                     ───────────
   create_vm           hv_vm_create
   add_memory          hv_vm_map
   create_vcpu         (nothing)
   set_register        (stored)
   start_interrupt_
     controller        hv_gic_create
                                      attach_to_thread   hv_vcpu_create, all registers
                                      run ─┬─ hv_vcpu_run ◄──────────────┐
                                           ├─ device: DeviceAccess ──────┤
                                           ├─ PSCI: psci::execute ───────┤
                                           ├─ else: exception in guest ──┘
                                           └─ stop, reset or power-off: return
```

- **Creation of a vCPU.** The framework needs the thread of the vCPU, and an interrupt controller
  that exists already. KVM needs all vCPUs before the interrupt controller starts. `create_vcpu`
  therefore only stores the registers, and `attach_to_thread` creates the vCPU. This order satisfies
  both.
- **PSCI.** [`psci.rs`](src/psci.rs) implements version 1.0. The vCPUs of a VM share a table of
  their states ([`vcpu_states.rs`](src/vcpu_states.rs)). A vCPU that is off waits for a change of
  this table, and not in the guest. A start resets all registers.
- **Interruption.** `hv_vcpus_exit` stops a vCPU, but an exit for any other reason takes precedence.
  A guest whose instructions all cause exits would never stop. The vCPU therefore also reads a flag
  after each exit.
- **Counter.** Each vCPU has an offset between the counter of the host and its own. All vCPUs of a
  VM receive the same value when they start to run. The counter of the host is
  `mach_absolute_time`, which stops while the Mac sleeps.
- **Snapshots.** The state of a vCPU contains all registers that the guest can change, in the format
  of KVM ([`vcpu_state.rs`](src/vcpu_state.rs)). It includes the registers of the interrupt
  controller that belong to a vCPU, because `hv_gic_state_create` omits them. The rest of the
  interrupt controller is a property list of 126 kB in a private format of macOS. Kiln stores it
  unchanged, so a snapshot of a Mac cannot continue on KVM.
- **Order of the vCPUs.** This list identifies the vCPUs by the order of their creation. The thread of
  a vCPU therefore waits until the threads of all lower indices have created theirs
  ([`vcpu_states.rs`](src/vcpu_states.rs)). Otherwise, a vCPU could lose its timer after a restore.
- **Record of written pages.** The framework has none, so Kiln write-protects the memory with
  `hv_vm_protect`. The first write to a page causes an exit, which records the page and makes it
  writable again ([`write_log.rs`](src/write_log.rs)). When the record is read, only the pages in it
  are protected again. Incremental snapshots, live migration and `kiln reclaim` use the
  record.
- **Features.** The processor has the generic model of Apple. The guest sees neither SME nor MTE.
- **Loading.** The functions are loaded at run time ([`functions.rs`](src/framework/functions.rs)).
  A program with this crate therefore also starts on older versions of macOS.

## How it fails

- **The guest is hostile.** An access that the processor does not describe, such as `ldp` from a
  device, causes an external abort in the guest. An unknown call of the firmware returns an error,
  and an unknown system register is an undefined instruction. None of them ends the VM.
- **Lost memory.** If the host cannot provide RAM, for example because a file has become shorter,
  the access causes an exit although the address has memory. The guest repeats it once, because
  another thread may have added the memory meanwhile. After the second exit, `run` returns
  `MemoryFault`.
- **Missing parts.** Doorbells, interrupts from events and devices of the host do not exist, and
  their methods return `None`. Debugging the guest returns `MissingCapability`.
- **An invalid snapshot.** The framework validates the state of the interrupt controller. In a test
  with 20,000 modified states (macOS 26.5), it refused 73 % and accepted 27 %. An accepted state with
  wrong values affects only the guest. Three states ended the process with `SIGTRAP`, all because of
  bit 7 (`E1NWF`) in `GICD_CTLR`, which the framework does not implement.
- **A write of the same bit by a guest** also ends the process with `SIGTRAP`. The framework handles
  this register itself, so Kiln cannot prevent it. The process contains only this VM, which the guest
  could also power off.
- **A missing entitlement** is an error of `create_vm`, which names it.
- **A vCPU in another thread.** The end of the thread destroys the vCPU. Later requests fail.

## Compared with other projects

Firecracker and Cloud Hypervisor do not run on macOS. Decision
[0261](../../docs/decisions/0261-hypervisor-independent-core.md) compares this backend with QEMU and
libkrun.

## Code map

| File | Content |
|---|---|
| [`src/hypervisor.rs`](src/hypervisor.rs) | `HypervisorFramework`: opens the framework, and reports the features of the host |
| [`src/vm.rs`](src/vm.rs) | the VM, with memory and interrupts |
| [`src/vcpu.rs`](src/vcpu.rs) | the vCPU, its registers and its clock |
| [`src/vcpu_state.rs`](src/vcpu_state.rs) | the state of a vCPU in a snapshot |
| [`src/exits.rs`](src/exits.rs) | the action for each exit |
| [`src/syndrome.rs`](src/syndrome.rs) | decodes the description of an exit |
| [`src/exception.rs`](src/exception.rs) | exceptions that Kiln causes in the guest |
| [`src/registers.rs`](src/registers.rs) | the numbers of the registers, and their values after a reset |
| [`src/psci.rs`](src/psci.rs) | the firmware interface |
| [`src/vcpu_states.rs`](src/vcpu_states.rs) | the start and the interruption of vCPUs |
| [`src/interrupt_controller.rs`](src/interrupt_controller.rs) | the numbers of interrupts |
| [`src/guest_mappings.rs`](src/guest_mappings.rs) | the memory of the guest, with its owners |
| [`src/write_log.rs`](src/write_log.rs) | the pages that the guest has written |
| [`src/framework.rs`](src/framework.rs), [`src/framework/`](src/framework) | all calls of the framework |

## Tests

```bash
cargo test -p kiln-hypervisor-framework                # without VMs
cargo test -p kiln-hypervisor-framework -- --ignored   # with VMs, on a Mac with macOS 26
```

- The unit tests cover the decoder, the exceptions, PSCI and the states of the vCPUs. Property tests
  pass arbitrary syndromes and firmware calls.
- [`tests/guests`](tests/guests) runs guests of a few instructions with 1 MiB of RAM.
  [`hostile_guests.rs`](tests/guests/hostile_guests.rs) contains those that try to end or block the
  VMM. [`snapshots.rs`](tests/guests/snapshots.rs) continues guests in a new VM, and
  [`written_pages.rs`](tests/guests/written_pages.rs) compares the record with the writes of a guest.
  Each test ends after 30 s at the latest.
- A unit test in [`registers.rs`](src/registers.rs) reads all registers that the framework offers,
  and fails if the state of a vCPU omits one without a known reason. The guest tests and this test
  need a Mac.

macOS allows only signed programs to create a VM. `.cargo/config.toml` names
[`run-signed`](../../lab/mac-hypervisor/run-signed) as the runner of Cargo, which signs these tests
and `kiln` locally.

## Decisions

[0261](../../docs/decisions/0261-hypervisor-independent-core.md): the boundary between Kiln and the
hypervisor, the oldest version of macOS, and the measurements.

[0267](../../docs/decisions/0267-snapshots-on-macos.md): snapshots, forks, and the record of written
pages.
