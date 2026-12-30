# kiln-hypervisor

Hypervisor traits for VMs and vCPUs, and their KVM backend.

**Runs in** the VM process, mainly on the vCPU threads · **Works on** Linux; on macOS, only the
traits · **Uses `unsafe`** for system calls and for memory that KVM shares

## The problem

A VMM needs only a few operations of a hypervisor: create a VM, add memory, run a vCPU, raise an
interrupt. The interface of KVM is much larger, and its details are easy to get wrong. If a VMM uses
KVM directly in many places, its devices cannot be tested without KVM, and each mistake has to be
found in a complete VM.

This crate contains all KVM calls of Kiln. The other crates use a small set of Rust traits. It also
determines two costs that matter for speed:

- **Leaving the guest.** On an Intel Pentium J5040, each access that Kiln handles costs the guest
  about 3 µs. Notifications and interrupts therefore cause no exits to Kiln.
- **Creating the interrupt controllers.** KVM needs 404 µs for the complete set of a PC, but only 5
  µs for the variant that Kiln uses. (Median of 389 VMs, on the same processor.)

## Background: KVM

KVM is the part of the Linux kernel that uses the virtualization support of the processor. A VMM
opens `/dev/kvm`, and controls KVM through file descriptors: one for the VM, and one for each vCPU.

A vCPU is an ordinary thread of the VMM. The thread calls `KVM_RUN`, and the processor then executes
the code of the guest directly. If the guest does something that the hardware cannot complete, for
example an access to a device, the processor returns to the kernel. This is an *exit*. KVM handles
many exits itself, and passes the others to the VMM:

```text
        guest code                    KVM (host kernel)              Kiln
            │                               │                          │
   entry ┌──┤◄──────────────────────────────┤◄──── KVM_RUN ────────────┤
         │  │ runs at full speed            │                          │
         └─►│                               │                          │
            ├── local APIC access ─────────►│ handled in the kernel    │
            │◄──────────────────────────────┤                          │
            ├── device register read ──────►├─────────────────────────►│ device
            │                               │                          │ code
            │◄──────────────────────────────┤◄──── KVM_RUN ────────────┤
```

On aarch64, the interrupt controller is a *GIC* (generic interrupt controller), and KVM emulates all
of it. Its *interrupt translation service* (ITS) receives the message-signalled interrupts of PCI
devices. *PSCI* is the firmware interface through which a guest starts vCPUs and powers off. KVM
implements PSCI too, and passes only power-off and reset to the VMM. With `Vcpu::set_availability`,
the VMM withholds a vCPU from the guest, and KVM refuses to start it. On x86-64, KVM stores such a
start until the vCPU runs, and `Vcpu::set_availability` discards it.

Four mechanisms avoid exits to the VMM:

- **Memory slots.** The VMM tells KVM which part of its own memory is the RAM of the guest. Accesses
  to RAM then require no exits, apart from the first access to a page.
- **`ioeventfd`.** A write to a specific address only signals an event. A device thread waits for
  the event, and the vCPU continues. Kiln calls such an address a *doorbell*.
- **`KVM_SIGNAL_MSI`.** The reverse direction: a device thread passes an interrupt message, and KVM
  delivers it to the guest, whose vCPU does not stop.
- **`irqfd`.** KVM raises an interrupt when an event is signalled. Only back ends outside the VMM
  need this mechanism, such as vhost-net.

The *time stamp counter* (TSC) is a register of the processor that counts at a constant frequency.
Guests use it to read the time without an exit.

## How it works

```mermaid
flowchart TB
    subgraph traits["traits (independent of KVM)"]
        hypervisor["Hypervisor"] -->|creates| vm["Vm"]
        vm -->|creates| vcpu["Vcpu"]
        vm --- interrupt["InterruptController"]
        vm --- pluggable["PluggableMemoryController"]
        vm --- readonly["ReadOnlyMemoryController"]
        vm --- registers["DeviceMemoryController"]
        vm -.-|optional| doorbell["DoorbellController"]
        vm -.-|optional| pages["WrittenPageRecorder"]
        vm -.-|optional| host["HostDeviceController"]
        interrupt -.-|optional| lines["InterruptLineController"]
        vm -.-|optional| saved["SavableInterruptController<br>(aarch64)"]
    end
    vcpu -->|"device accesses"| access["DeviceAccess<br>(implemented by the bus)"]
    traits -.->|implemented by| kvm["kvm.rs, kvm/"]
```

**Small traits for devices.** A network device needs only doorbells and interrupts, but no complete
VM. `Vm` therefore consists of several traits. Device tests implement only the required trait, and
run without KVM.

**Optional parts.** Some hypervisors have no doorbells, no `irqfd`, or no record of written pages.
A method of `Vm` returns each of these parts as an `Option`. If the part is missing, the VMM uses a
slower path, as for doorbells, or reports an error that names the missing feature. No backend
implements a method that only fails.

**The run loop.** `Vcpu::run` enters the guest, and returns only if the vCPU is interrupted, if it
reaches a trap of the debugger, or if the guest crashes with a triple fault or uses PSCI to reset or
power off. All device accesses are passed to `DeviceAccess`. A read from an address without a device
returns all ones, as on a PC.

**Interrupting a vCPU.** A pause must stop all vCPUs immediately. Only a signal causes a thread to
leave the guest. There is a race: the signal may arrive immediately before the thread enters the
guest, and would then have no effect. Kiln therefore blocks the signal in the thread, and KVM
unblocks it only while the guest runs:

```text
signal arrives while the guest runs:       signal arrives before KVM_RUN:
  KVM_RUN ──guest──✕ immediate exit          ✕ pending ── KVM_RUN ── immediate exit
```

The signal comes from a timer that the vCPU thread creates and another thread arms. The kernel
accepts only threads of the same process as the destination of a timer, so the VMM needs no
permission to send signals to other processes.

**Split interrupt controller (x86-64).** KVM emulates only the local APIC of each vCPU, which is
critical for performance. The I/O APIC for legacy interrupt lines is in Kiln
([`kiln-interrupts`](../kiln-interrupts)).

**Interrupt controller (aarch64).** The part of the GICv3 that receives message-signalled interrupts
depends on the hypervisor: an ITS or a GICv2m frame. `HostFeatures::message_controller` returns the
kind, which the firmware tables pass on to the guest. KVM emulates a GICv3 with an ITS. Two rules of
KVM determine the order of the start: no vCPU can be created after the start of the GIC, and no
`irqfd` can be connected before it.

```text
create all vCPUs ──► start the GIC and the ITS ──► connect the interrupts ──► run
```

Interrupt lines 0 to 31 are the shared interrupts of the GIC, for platform devices. All other lines
are messages for the ITS. A message contains the ID of the PCI device, because the ITS has a
separate table of interrupts for each device.

The state of the GIC consists of its registers and of tables in the guest memory, which the ITS and
the redistributors write on request. The order of a restore matters:

1. The vCPUs and the guest memory have their state, because KVM reads the tables from the memory.
2. The distributor is enabled. KVM delivers a pending interrupt only if the distributor is enabled
   when the interrupt becomes pending.
3. All other registers and the tables are restored.

A reboot restores the register values of a new GIC.

A vCPU can be in the middle of an interrupt when it is saved, and then has an active priority that
masks other interrupts. The GIC keeps no such record for a message-signalled interrupt. Kiln
therefore removes an active priority without an active interrupt from the state. Otherwise, some
hosts mask all interrupts of the restored vCPU forever.

**State of a vCPU.** `Vcpu::state` returns all registers as one value. It is used for two purposes:

- *Snapshots:* the value can be saved, and restored in another process.
- *Reset:* Kiln saves the state of each new vCPU, and restores it if the guest reboots. Kiln
  therefore does not need a list of reset values, which would differ between processor models.

The order of the KVM requests matters. For example, the nested virtualization state depends on the
model-specific registers. On aarch64, KVM lists all registers of a vCPU, and the state is this list
with the values. Kiln therefore has no table of aarch64 registers. On x86-64, KVM's list omits some
registers of the Hyper-V interface, and Kiln adds them. The vectors of SVE, the scalable
vector extension, are part of the list if the vCPU has SVE.

**Clocks.** The TSC of a vCPU is the TSC of the host plus an offset. A simple save and restore of
the counters would result in a small difference between the vCPUs, because they cannot be read at
the same instant. KVM reports all clocks of the VM and the host for one common instant
(`ClockReading`), and Kiln computes the offsets from it. The TSCs of the vCPUs therefore remain
synchronised. On aarch64, KVM has one offset for the counters of all vCPUs, so they are always
synchronised.

**Dirty tracking.** For snapshots, KVM can record which pages the guest writes. KVM detects only
writes by the guest. [`kiln-memory`](../kiln-memory) records the writes by Kiln itself.

**Files as memory.** `Vm::add_attached_files` gives the guest direct access to files that are mapped
into the VM process. `Vm::remove_attached_file` ends this access while the guest runs. The VM owns a
reference to each mapping, so a file stays mapped for as long as a vCPU can access it. Writes to the
files are not recorded, because a snapshot does not contain the files. KVM forwards a write to a
read-only file to a device, which ignores it.

**Undecoded accesses (aarch64).** KVM can forward an access to a device only if the instruction
loads or stores one general-purpose register. Other instructions, such as `stp`, SIMD and atomic
instructions, cause an external abort in the guest if they write to a read-only file, or access an
address without memory. Linux ends a process with `SIGBUS` in this case.

**Debugger.** `Vcpu::set_debugging` sets the breakpoints, watchpoints and steps of a debugger, whose
types are in [`kiln-debugger`](../kiln-debugger). The vCPU then stops with `VcpuStop::Trap`. KVM
uses the debug registers of the processor for it, so those of the guest have no effect in the
meantime. Without a debugger, KVM does not intercept any debug exception.

## How it fails

- **`/dev/kvm` is missing or not accessible, or KVM is too old:** `Kvm::open` checks all required
  capabilities at the start, and names the missing one.
- **An aarch64 host has pages of 16 or 64 KiB:** `Kvm::open` returns an error that names the size.
- **An aarch64 host has no GICv3:** the creation of a VM fails, and the error names the missing
  device of KVM.
- **The guest crashes with a triple fault:** the vCPU stops with `VcpuStop::TripleFault`.
- **The guest causes an error in KVM:** `Vcpu::run` returns an error. The VM ends, but Kiln does not
  crash.
- **A snapshot contains an invalid vCPU state:** Kiln checks the sizes, and KVM checks the values.
  The restore fails.
- **A snapshot contains the GIC state of another host kernel:** KVM refuses an unknown GIC revision,
  and the restore fails.
- **A snapshot contains a register that this host does not have:** the restore fails, unless the
  value is 0. A guest that never used the register does not notice the difference.
- **The TSC frequency of the host differs from the snapshot:** the processor scales the counter. If
  it does not support scaling, the restore fails. Differences of up to 250 parts per million are
  ignored.
- **A signal arrives during the creation of a VM:** KVM cancels the creation, and Kiln repeats it.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker 1.19.0 | Cloud Hypervisor 55.0 |
|---|---|---|---|
| Abstraction | traits | none, uses KVM directly | traits |
| Backends | KVM | KVM | KVM and Microsoft Hypervisor |
| Interrupt controllers in KVM, x86-64 | only local APICs | all, and the PIT timer | only local APICs |
| Interrupt controller, aarch64 | GICv3 with ITS | GICv3 with ITS, or GICv2 | GICv3 with ITS |
| SVE for aarch64 guests | on, if the host supports it; a CPU profile can hide it | with a custom CPU template | on, if the host supports it |
| Pointer authentication for aarch64 guests | on, if the host supports it | with a custom CPU template | no |
| Debugger of the guest | software and hardware breakpoints, watchpoints and steps, at any time | with a build option: software and hardware breakpoints and steps | with a build option: hardware breakpoints and steps |
| Interruption of a vCPU | blocked signal | signal handler sets `immediate_exit` | signal, repeated every 10 ms |
| Reset of a vCPU | restores the initial state | not supported: a reboot ends the process | creates new vCPUs |

The traits of Cloud Hypervisor cover more: three processor architectures, and confidential VMs.

## Code map

| File | Contents |
|---|---|
| `hypervisor.rs`, `vm.rs`, `vcpu.rs` | the main traits |
| `doorbell_controller.rs`, `interrupt_controller.rs`, `signals.rs` | doorbells and interrupts |
| `pluggable_memory_controller.rs`, `read_only_memory_controller.rs` | memory hotplug and read-only memory |
| `device_memory_controller.rs`, `kvm/host_devices.rs` | PCI devices of the host: their registers in the guest, and their files in KVM |
| `written_page_recorder.rs`, `host_device_controller.rs` | optional parts: the record of written pages, and devices of the host |
| `x86_64.rs`, `x86_64/` | the traits and types for x86-64: `cpuid`, registers, clocks and the state of a vCPU |
| `aarch64.rs`, `aarch64/` | the traits and types for aarch64: registers, counters, and the states of a vCPU and of the GIC |
| `kvm.rs` | opening KVM, and its required capabilities |
| `kvm/vm.rs`, `kvm/memory_slots.rs` | the VM and its memory slots |
| `kvm/vcpu.rs`, `kvm/interruption.rs` | the run loop, and the signal |
| `debugging.rs`, `kvm/x86_64/debugging.rs`, `kvm/aarch64/debugging.rs` | breakpoints, watchpoints and steps for a debugger |
| `statistics.rs`, `kvm/statistics.rs` | the statistics that KVM collects for a vCPU |
| `kvm/x86_64.rs` | `cpuid`, model-specific registers and the preparation of a VM |
| `kvm/x86_64/vcpu.rs`, `kvm/x86_64/registers.rs` | the registers of a vCPU |
| `kvm/x86_64/vcpu_state.rs`, `kvm/x86_64/vcpu_state/` | access to the complete state of a vCPU |
| `kvm/x86_64/hyper_v.rs`, `x86_64/hyper_v.rs` | the Hyper-V interface, for Windows |
| `kvm/x86_64/vcpu_clock.rs`, `kvm/x86_64/vm_clock.rs` | the clocks |
| `kvm/aarch64.rs` | the preparation of a VM: processor type, features and address size |
| `kvm/aarch64/interrupt_controller.rs` | the GICv3 and the ITS |
| `kvm/aarch64/interrupt_controller_state.rs` | the save, the restore and the reset of the GICv3 and the ITS |
| `kvm/aarch64/interrupt_controller_registers.rs` | the registers in this state, in the order of a restore |
| `kvm/aarch64/device.rs` | the attributes of a device in KVM |
| `kvm/aarch64/vcpu.rs`, `kvm/aarch64/vcpu_state.rs` | access to the registers and the complete state of a vCPU |
| `kvm/aarch64/external_abort.rs` | external aborts for accesses that KVM cannot decode |
| `kvm/aarch64/writable_features.rs` | the feature registers that a VMM can limit |
| `kvm/aarch64/vcpu_clock.rs` | the counters |

[`kiln-vmm`](../kiln-vmm) contains the vCPU threads, and [`kiln-cpu`](../kiln-cpu) determines the
`cpuid` leaves.

## Tests

```bash
cargo test -p kiln-hypervisor     # Linux only
cargo xtask test              # includes the tests that need KVM
cargo xtask test --on mac               # the tests for aarch64, with KVM, on a Mac
```

- The tests in `tests/real_mode_guests.rs` run minimal guests that consist of a few instructions.
  They check each trait on KVM, for example the restore of a vCPU in another VM.
- The tests in `tests/aarch64_guests` do the same for aarch64, including interrupts through the ITS
  and the restore of a pending interrupt.
- `tests/vm_creation.rs` creates VMs while signals arrive.
- Unit tests cover the conversions between the types of Kiln and KVM.

## Decisions

- [0011](../../docs/decisions/0011-interrupting-vcpus.md): vCPU interruption with a blocked signal
- [0012](../../docs/decisions/0012-split-irqchip.md): split irqchip
- [0043](../../docs/decisions/0043-a-machine-that-starts-again.md): in-place machine reset
- [0055](../../docs/decisions/0055-what-time-it-is-after-a-restore.md): guest time after a restore
- [0190](../../docs/decisions/0190-gdb-stub.md): debugger of the guest
- [0212](../../docs/decisions/0212-signals-from-timers.md): signals to vCPUs from timers
- [0112](../../docs/decisions/0112-architecture-specific-modules.md): architecture-specific modules
- [0162](../../docs/decisions/0162-sve-in-aarch64-guests.md): SVE in aarch64 guests
- [0113](../../docs/decisions/0113-aarch64-kvm-backend.md): GICv3 with ITS and KVM register list on
  aarch64
- [0197](../../docs/decisions/0197-withheld-vcpus-on-aarch64.md): withheld vCPUs on aarch64
- [0201](../../docs/decisions/0201-uefi-firmware.md): withheld vCPUs on x86-64
- [0154](../../docs/decisions/0154-page-size-of-the-host.md): page size of the host
