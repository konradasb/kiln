# 0261: Hypervisor-independent core

**Context.** Kiln runs only on KVM. The traits of `kiln-hypervisor` have a second backend in mind,
but the crate and 39 others compile only for Linux, and KVM shows through the traits in several
places. Kiln should also run on Hypervisor.framework of macOS, and later perhaps on the Microsoft
Hypervisor (MSHV). This decision replaces [0068](0068-no-macos-backend-for-now.md), which deferred
the macOS backend, and the part of [0152](0152-client-commands-on-macos.md) that limits local VMs to
Linux.

Two boundaries are involved. The *hypervisor* runs vCPUs and delivers interrupts. The *host system*
provides events, memory, files, threads and confinement. MSHV is a second hypervisor on the same
host system. Hypervisor.framework is a second one of both kinds. The two boundaries are therefore
separate.

**Choice: the hypervisor.**

1. **One crate for the interface, and one for each backend.** `kiln-hypervisor` keeps the traits and
   the neutral types, and has `unsafe` code only to read a counter. `kiln-kvm` and
   `kiln-hypervisor-framework` implement the traits. One function in `kiln-vmm` opens the hypervisor
   of the host. All other code has a `dyn Hypervisor`, `dyn Vm` or `dyn Vcpu`.
2. **Dispatch stays dynamic.** The loop over the exits of a vCPU is inside `Vcpu::run`, so a dynamic
   call occurs only for an exit that reaches a device. On KVM, doorbells and the interrupts of vhost
   and VFIO never leave the kernel, and an interrupt of a Kiln device costs one dynamic call and one
   `ioctl`, as before. The only new dynamic call on KVM is that of the interrupter which stops a
   vCPU. It sends a signal, which takes far longer.
3. **An optional part is an `Option` of a trait object, not a flag.** `Vm` returns `None` for a part
   that its hypervisor lacks. A caller cannot forget this case, and a backend contains no method
   that only pretends to work. A spec that needs a missing part fails before the VM starts, with an
   error that names the part and the hypervisor.
4. **The backend names its message controller**, for the device tree and the ACPI tables: an ITS, or
   a GICv2m frame with a range of interrupts. Linux has a driver for both.

| Part of the interface | KVM | Hypervisor.framework | MSHV |
|---|---|---|---|
| RAM, read-only memory, vCPUs, registers, interruption | required | required | required |
| Interrupts by message and by pin | required | required | required |
| Clocks, pause, reset of the interrupt controller | required | required | required |
| Doorbells as events (`ioeventfd`) | yes | no: the device receives the write | yes |
| Interrupts from events (`irqfd`) | yes | no | yes |
| Devices of the host (VFIO) | yes | no | yes |
| Record of written pages | yes | possible, not in the first version | yes |
| State of the interrupt controller | yes | opaque, not in the first version | yes, on x86-64 |
| Statistics of the kernel | yes | no | no |

**Choice: the host system.**

1. **A module for each host system, with common names**, in the crate that owns the service. This is
   the rule of [0112](0112-architecture-specific-modules.md) for architectures. A single `cfg` for
   each crate selects the module, and none occurs within a function.
2. **No crate for the platform as a whole.** It would collect unrelated services. Only the event is
   shared by most crates, and gets a crate of its own, `kiln-event`.
3. **Kiln's own interface, not an emulation of Linux.** No module offers `epoll` or `eventfd` on
   macOS.
4. **A crate for a Linux facility compiles on macOS, and fails there.** Examples are `kiln-tap`,
   `kiln-vhost`, `kiln-passthrough` and `kiln-fork`. Only their lowest layer, the system calls,
   depends on the system. On macOS, it returns an error that names Linux. `kiln-vmm` therefore needs
   no `cfg` where it uses these crates, and refuses the features in one place before it creates
   anything.

| Service | Crate | Linux | macOS |
|---|---|---|---|
| Event | `kiln-event` | `eventfd` | `kqueue` with a user event |
| Event loop | `kiln-event-loop` | `epoll` | `kqueue` |
| Guest memory | `kiln-memory` | `mmap`, `memfd`, huge pages, `userfaultfd` | `mmap`, unlinked files |
| Userspace networks | `kiln-user-network` | passt | gvproxy ([0264](0264-userspace-networking-on-macos.md)) |
| Disk I/O | `kiln-block` | `io_uring`, or a worker for each queue | a worker for each queue ([0128](0128-disk-io-without-io_uring.md)) |
| Shared directories | `kiln-file-server` | `O_PATH`, Landlock | names with inodes, a sandbox profile ([0265](0265-shared-directories-on-macos.md)) |
| Container images | `kiln-image-store` | `memfd`, pidfd, Landlock | shared memory, `kqueue`, a sandbox profile ([0266](0266-container-images-on-macos.md)) |
| Confinement | `kiln-confinement` | seccomp, Landlock, capabilities | a sandbox profile for the process |

An event must wake its worker for each signal, although no task reads its `eventfd`. A `kqueue`
within another one reports only the first signal until it is read. The event loop on macOS therefore
reads an event before it runs the task. A signal takes 0.19 µs and the read 0.10 µs. In a test with
200,000 signals from another thread, none was lost.

**Choice: Hypervisor.framework.**

- **macOS 26 on Apple silicon** is the oldest version. macOS 15 introduced the interrupt controller
  in the kernel, but maps memory only in units of 16 KiB. macOS 26 can map 4 KiB, and Kiln exposes
  PCI configuration spaces ([0029](0029-configuration-spaces-as-memory.md)) and other pages of this
  size. Every Mac with Apple silicon can run macOS 26.
- **The framework is loaded at run time.** The same program remains the client for other macOS
  versions, and reports there why it cannot run a VM.
- **The vCPU is created in the thread that runs it**, because the framework binds it to this thread.
  `Vm::create_vcpu` returns a vCPU that keeps its registers in memory until `attach_to_thread`. The
  contract of the traits does not change. In particular, the interrupt controller still starts after
  `create_vcpu`, as KVM requires, and before the real creation, as the framework requires.
- **The backend implements PSCI**: the start and the stop of vCPUs, reset and power-off. On KVM,
  this is part of the kernel. An unknown call returns an error to the guest. An access that the
  framework cannot decode causes an external abort in the guest, as on KVM. No guest action can end
  the process by a panic.
- **Registers have the IDs of KVM**, which encode the names of the architecture. QEMU does the same.
- **Host features come from the hypervisor, not from a temporary VM**, because a process can have
  only one VM.
- **The bindings are part of the backend**, in one module with `unsafe` code. They need a small part
  of what a general crate contains.

**First version on macOS.** aarch64 Linux guests with direct kernel boot, several vCPUs, the serial
console, disks, vsock, entropy, balloon, pause, reboot and power-off, with `kiln run`, background
VMs and the API of each VM. The following fail with an error:

- snapshots, crash dumps, forks and migration, because the state of the interrupt controller is
  opaque and needs an addition to the snapshot format. Since [0267](0267-snapshots-on-macos.md),
  all of them work;
- network cards, because taps, `passt` and vhost exist only on Linux;
- shared directories, PCI devices of the host, `userfaultfd`, huge pages, CPU pinning, the jail and
  container images;
- SVE and nested virtualization.

Later decisions added networks ([0264](0264-userspace-networking-on-macos.md)), shared directories
([0265](0265-shared-directories-on-macos.md)) and container images
([0266](0266-container-images-on-macos.md)).

**Confinement on macOS.** The control thread installs a sandbox profile with `sandbox_init` once all
files are open, before the guest runs. The profile denies everything except the removal of the VM's
own files, connections to the sockets in `vsock.host_ports` and the restoration of the terminal. A
compromised process can neither open other files, nor start programs, nor use the network. In
contrast to Linux, the process can still use most system calls, and there is no jail. A compromised
process therefore has more ways to attack the kernel
([kiln-confinement](../../crates/kiln-confinement/README.md#macos)). `sandbox_init` is deprecated,
but its replacement, the App Sandbox, applies from the start of a program and would prevent Kiln
from opening the files of the user.

**MSHV.** It is a third backend crate on Linux, and changes no device and no host service.
`/dev/mshv` has its own `irqfd` and `ioeventfd`, which accept the same events. On x86-64, an exit
for a memory access contains the bytes of the instruction, but no decoded access. The backend must
therefore contain an instruction emulator and a walk of the guest's page tables. They process data
of the guest, and need proofs and fuzz targets. In Cloud Hypervisor, the emulator has about 3,000
lines. The interface needs only register and memory access for it, which the backend has already.

**Comparison.** State of 30 December 2026.

| Project | Boundary to the hypervisor | Host services | On macOS |
|---|---|---|---|
| [Cloud Hypervisor][ch] | traits `Hypervisor`, `Vm`, `Vcpu`; KVM and MSHV; compile features and default methods for missing parts | Linux only | not supported |
| [crosvm][crosvm] | the same three traits, one more for each architecture, and queries for capabilities; six backends | crate `base` with a module for each system | no backend; most functions of the macOS module are `todo!()` |
| [QEMU][qemu] | table of functions for each accelerator | portability layer in C | interrupt controller of the kernel, written pages through `hv_vm_protect`; no ITS |
| [libkrun][libkrun] | none: `cfg` for each system throughout, with one vCPU implementation each | `epoll` and `eventfd` emulated on `kqueue` and pipes | disks, vsock, network and shared directories; no interface for snapshots in its header |
| [smolvm][smolvm] | the C interface of a patched libkrun | those of libkrun, and `cfg` in its own code | checkpoints and copy-on-write branches; a checkpoint also resumes on aarch64 Linux |
| [vmm-reference][reference] | none: KVM directly | Linux only | not supported |
| [applevisor][applevisor], [xhypervisor][xhypervisor] | bindings only | none | bindings of the framework |

- **Adopted:** separate traits for architectures (crosvm, and Kiln since 0112), the register IDs of
  KVM on macOS (QEMU), and a separate type for events (crosvm).
- **Avoided:** `cfg` in common code. libkrun has 336 conditions for macOS, 33 of them in one file.
  Also avoided: `epoll` on macOS, and `panic!` or `assert` for an exit that the guest controls,
  which occur in libkrun and in QEMU.
- **smolvm shows what is possible later:** snapshots and copy-on-write clones on macOS, which has no
  `userfaultfd`. It disables pointer authentication in the guest, because a checkpoint with signed
  pointers of Apple silicon cannot resume on another processor.

No code of these projects is used.

**Rejected.**

- *A type parameter for the hypervisor.* It would spread to `Machine`, all devices and all tests,
  and save a call of a few nanoseconds after an exit of more than 1 µs.
- *Virtualization.framework.* It contains its own devices, so the devices of Kiln would be unused.
- *The libraries of libkrun.* Kiln would then have two VMMs with different behaviour.
- *macOS 15, with traps for reads of small read-only pages.* This would be a second path for every
  such page. It cannot be tested on the available hardware, which has macOS 26.
- *An exit to common code for each reason, as in Cloud Hypervisor.* Common code would then have to
  know the reasons of every hypervisor.

**Evidence.** A probe in C on an Apple M4 with macOS 26.5.1, with one vCPU and 512 MiB:

| Operation | Time |
|---|---:|
| Creation of a VM | 54 to 350 µs |
| Mapping of 512 MiB | 7 to 13 µs |
| Read from a device, until the guest continues | 1.3 µs |
| Interruption of a vCPU that is in a loop | 8.3 µs |
| Interrupt by message from another thread to a waiting vCPU, until the guest has handled it and exits | 79 µs |
| Write protection of one page, with units of 16 KiB and 4 KiB | 0.27 and 0.33 µs |

- The interrupt controller of the kernel delivers the virtual timer, and an idle vCPU (`WFI`) waits
  in the kernel. Neither causes an exit.
- Pages of 4 KiB can be mapped after `hv_vm_config_set_ipa_granule`. Without it, the framework
  refuses them.
- `hv_vcpus_exit` does not stop a vCPU whose instructions all cause other exits, for example with
  exception vectors at an address without memory. The backend therefore also reads a flag after each
  exit.

The unit of 4 KiB makes memory accesses of the guest slower. A guest with one vCPU read 256 MiB: in
random order, where each address depends on the previous read, and in sequence. The table has the
medians of 40 VMs for each cell, in random order. The Mac was also busy with other work. The last
column has the 95% confidence interval of the change.

| Access | Pages of the guest | Unit of 16 KiB | Unit of 4 KiB | Change |
|---|---|---:|---:|---:|
| Random, time per read | 2 MiB | 103 ns | 109 ns | +5.5% (+2.9% to +9.2%) |
| Random, time per read | 4 KiB | 113 ns | 121 ns | +7.4% (+1.2% to +9.8%) |
| Sequential, GB/s | 2 MiB | 67.0 | 65.0 | -2.9% (-5.2% to 0.0%) |
| Sequential, GB/s | 4 KiB | 62.8 | 60.2 | -4.2% (-7.2% to -0.7%) |

**Known limits.**

- Doorbells cause an exit on macOS, so each notification of a queue costs at least 1.3 µs in the
  vCPU.
- The host has pages of 16 KiB. The balloon returns memory only if all four guest pages of a host
  page are free.
- Guest memory in units of 4 KiB is slower than in units of 16 KiB, as measured above. The
  framework has one unit for the whole VM, so RAM cannot have the larger one.
- The redistributors of the interrupt controller occupy 32 MiB of guest addresses for any number of
  vCPUs. The address map of Kiln has room for them.
- The counter of the guest stops while the Mac sleeps, so its wall clock is late afterwards.
  *Update:* the sleep now counts as a pause
  ([0311](0311-guest-clocks-after-the-sleep-of-a-mac.md)).
- The program needs the entitlement `com.apple.security.hypervisor`, so each build must be signed. A
  local signature is sufficient, and the release task writes it on Linux
  ([0156](0156-macos-client-in-releases.md)).

**Consequences.**

- The behaviour on KVM, the snapshot format and the API do not change.
- Host pages of 16 KiB become possible in `kiln-memory`. Kiln on Linux still requires 4 KiB
  ([0154](0154-page-size-of-the-host.md)).
- Tests of the backend run on a Mac without a Linux VM. Tests with KVM remain in the Linux VM.

[applevisor]: https://github.com/impalabs/applevisor
[ch]: https://github.com/cloud-hypervisor/cloud-hypervisor/tree/main/hypervisor
[crosvm]: https://github.com/google/crosvm/tree/main/hypervisor
[libkrun]: https://github.com/containers/libkrun
[qemu]: https://github.com/qemu/qemu/blob/master/target/arm/hvf/hvf.c
[reference]: https://github.com/rust-vmm/vmm-reference
[smolvm]: https://github.com/smol-machines/smolvm
[xhypervisor]: https://github.com/RWTH-OS/xhypervisor
