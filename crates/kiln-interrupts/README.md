# kiln-interrupts

Interrupt delivery: messages, MSI routes and a userspace I/O APIC.

**Used by** `kiln-pci`, `kiln-virtio`, `kiln-vmm`, `kiln-passthrough` · **Uses** `kiln-hypervisor`,
`kiln-bus` · **Linux only**, the I/O APIC on x86-64 only · **No `unsafe`**

## The problem

A device interrupts the guest whenever it has completed work. The path of that interrupt is part of
the latency of every disk request and every network packet, and creating the interrupt controllers
is part of every VM start. Kiln's choice of controllers makes both short:

| | Kiln: split irqchip | Full irqchip in KVM |
|---|---:|---:|
| Creation of the irqchip | 5 µs | 404 µs |
| Message-signalled interrupt to a running guest | 1.00 µs | 1.01 µs |
| I/O APIC line to a running guest | same as a message | 5.74 µs |

These times were measured on an Intel Pentium J5040. Creation is the median of 389 VMs. The other
rows cover 5 rounds of 20,000 interrupts each, from the signal of an eventfd to the end of the
guest's interrupt handler, with the vCPU and the sender pinned to one CPU each ([decision
0012](../../docs/decisions/0012-split-irqchip.md)).

## Background: how an interrupt reaches a vCPU

**Interrupt controllers.** Each vCPU has a *local APIC*, which accepts interrupts for that vCPU. An
interrupt has a number from 0 to 255, the *vector*, which selects the handler in the guest.

- **PCI devices** send an interrupt as a message: a write of a 32-bit value to a special address
  (MSI). The address names the vCPU, and the value contains the vector. With *MSI-X*, a device has a
  table with one message for each of its interrupts, and the guest's driver fills in the table.
- **Older devices**, such as a serial port, have a wire instead. The wire leads to a pin of the *I/O
  APIC*, a chip that turns a signal into a message. The guest programs the message for each pin.

**Split and full irqchip.** KVM can emulate all of these controllers in the kernel (full), or only
the local APICs (split). With a split irqchip, the VMM emulates the I/O APIC.

**Two ways to raise an interrupt.** A device in the VMM has the choice between them:

- *With a request.* `KVM_SIGNAL_MSI` passes a message to KVM, which delivers it at once. On aarch64,
  `KVM_IRQ_LINE` does the same for a pin of the interrupt controller.
- *With an eventfd*, a counter in the kernel that a thread increments with a write. KVM can watch an
  eventfd (*irqfd*) on behalf of an interrupt line, whose number is called *GSI*. The *routing
  table* of the VM assigns a message to each line. Back ends in the kernel or in another process
  need an eventfd, because they have no access to the VM.

**An irqfd is slow to create and to remove.** Three costs matter:

- KVM accepts only a complete new routing table, and then waits until no vCPU uses the old one (an
  SRCU grace period).
- On processors that deliver interrupts to a running guest without an exit (posted interrupts), KVM
  registers each irqfd with the `irqbypass` module of the host. Before Linux 6.17, this module
  searches a list of the irqfds of *all* VMs under one lock.
- Each eventfd is a file descriptor.

The devices of the VM process therefore interrupt with a request. On an AWS server with 48 cores,
this increased the rate at which 1,000 VMs were restored, 100 at a time, from 420 to 4,133 VMs/s
([decision 0194](../../docs/decisions/0194-interrupts-without-irqfds.md)).

## How it works

```mermaid
flowchart LR
    G[guest] -- programs a message --> T[MSI-X table or I/O APIC]
    subgraph Kiln
        T -- connects --> I[Interrupt]
        D[device thread] -- InterruptSignal --> I
        I -- "only with an event" --> R[InterruptRouter]
    end
    B[vhost-net or another process]
    subgraph KVM
        E[eventfd] --> L[line and its route] --> A[local APIC of a vCPU]
    end
    I -- KVM_SIGNAL_MSI --> A
    R -- sets routes, connects eventfds --> L
    B -- signals --> E
```

- **`Interrupt`** is the guest's side: the message, or none while the guest masks the interrupt.
- **`InterruptSignal`** is the device's side. Any thread can raise the interrupt with it, and does
  not need to know the message or the mask.
- **`InterruptRouter`** delivers messages, and allocates the lines for interrupts with an event. KVM
  has 4096 lines. The first 24 are reserved on x86-64, and the first 32 belong to the pins on
  aarch64.
- **`IoApic`** emulates the registers of the I/O APIC, and converts the entry of a pin into a
  message. An interrupt from the serial port is therefore as fast as one from a disk. The price is
  paid when the guest programs a pin: each register access causes two exits from KVM, at about 3 µs
  each. Linux does this at boot and when it moves an interrupt to another vCPU. A PC has 24 pins,
  and Kiln has only 8 because Linux programs every pin at boot. A VM with a PCI device of the host
  has all 24.

**A masked interrupt remains pending.** A guest masks an interrupt while it must not receive it. The
device needs no knowledge of the mask:

```mermaid
sequenceDiagram
    participant D as device
    participant K as kiln-interrupts
    participant G as guest
    G->>K: mask the interrupt
    D->>K: raise the interrupt
    Note over K: the interrupt is pending
    G->>K: unmask the interrupt
    K->>G: interrupt
```

This is the *pending bit* that the MSI-X specification requires. A snapshot saves it for each masked
interrupt. A device holds the lock of the interrupt while it raises the interrupt, so that none
arrives after the guest has masked it.

**Only back ends outside the process have events.** A device with vhost-net or vhost-user calls
`InterruptSignal::use_events` when its driver is ready. The router then allocates a line for each
interrupt, sets the routes of all lines in one call, and connects the eventfds. While the guest
masks such an interrupt, KVM does not watch the eventfd, and the eventfd contains the pending bit.
The order matters: KVM drops the signal of a line without a route.

**A new VM raises no interrupts.** While Kiln builds, restores or forks a VM, the router postpones
interrupts, routes and connections. Shortly before the guest runs, the router sets the complete
routing table once, connects all eventfds, and raises the postponed interrupts.

**PCI devices of the host can have level-triggered interrupts** (`LevelSource`). Such a device masks
its interrupt when it signals it. The I/O APIC gives the message of the pin to all devices that share
it, and also sets a route for the pin itself. KVM then reports the end of the interrupt
(`KVM_EXIT_IOAPIC_EOI`), and the I/O APIC asks the devices of the pin to remove the mask. A device
whose cause persists signals the interrupt again.

**On aarch64, KVM emulates the complete interrupt controller**, a GICv3 with an *interrupt
translation service* (ITS), so this crate has no counterpart of the I/O APIC there.

- A platform device raises the interrupt of a GIC pin with a `PinSignal`. The guest masks the pin in
  the GIC.
- PCI devices send messages to the ITS, and work as on x86-64. A message also contains the ID of the
  device.

## How it fails

- **KVM refuses the routes or connections of a new VM.** The start, restore or fork fails with an
  error. A VM that lacks some of its interrupts could hang later.
- **KVM refuses a change by a running guest.** Kiln logs an error, and the interrupt does not work
  as the guest programmed it. The guest cannot cause this error.
- **The guest makes invalid accesses.** Accesses to the I/O APIC of any size but 32 bits, and
  accesses to registers that do not exist, have no effect. A message with a nonexistent destination
  reaches no vCPU.
- **The guest selects level-triggered mode for a device of Kiln.** A level-triggered interrupt
  repeats until the device lowers its wire. Kiln has no wires, and sends one message for each signal.
  All its devices on the I/O APIC work this way: the serial port, the power button, the VM
  generation ID, and the controllers for the hotplug of PCI devices and vCPUs.
- **A snapshot is from an I/O APIC with another number of pins.** The restore fails, because the
  guest would have programmed pins that do not exist.
- **All lines or file descriptors are in use.** An interrupt cannot get an event. A network with
  vhost-net is then served by Kiln itself, and a vhost-user device does not work. Other devices need
  neither lines nor file descriptors for their interrupts.

## Compared with Firecracker and Cloud Hypervisor

This table describes Firecracker 1.19.0 and Cloud Hypervisor 55.0.

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Irqchip | split | full | split |
| I/O APIC | in Kiln, 8 pins, or 24 with a PCI device of the host | in KVM | in the VMM, 24 pins |
| Level-triggered interrupts | for PCI devices of the host; sent as edges for others | yes, by KVM | yes |
| Interrupts of devices in the VMM | with a request | with an irqfd | with an irqfd |
| Masked MSI-X vector | the interrupt remains pending in the crate | the device checks the mask and sets a pending bit | the device checks the mask and sets a pending bit |
| Routing calls in a restore, with PCI | none, or one with vhost | one | one for each unmasked vector, and one for the I/O APIC |

Firecracker's devices are on virtio-MMIO by default, and use lines of KVM's I/O APIC. With
`--enable-pci`, they use MSI-X, as in Kiln.

## Code map

| File | Contents |
|---|---|
| `lib.rs` | the public interface of the crate |
| `interrupt.rs` | `Interrupt`: the guest's side of an interrupt |
| `signal.rs`, `pin_signal.rs` | `InterruptSignal` and `PinSignal`: the device's side |
| `line.rs` | the shared state of an interrupt: message, pending bit and event |
| `router.rs` | `InterruptRouter`: delivery, lines, routes and their postponement |
| `level.rs` | `LevelSource`: a device with a level-triggered interrupt |
| `io_apic.rs` | `IoApic`: the registers of the I/O APIC, and its saved state |
| `io_apic/redirection.rs` | the register pair of a pin, and its translation into a message |
| `recording_controller.rs` | a replacement for KVM in tests (feature `recording`) |

The MSI-X table itself is in `kiln-pci`, and the KVM calls are in `kiln-hypervisor`.

## Tests

```bash
cargo test -p kiln-interrupts     # on Linux
```

- Unit tests replace KVM with a controller that records routes and interrupts. They also count how
  often the routes are set, and give an interrupt an event in each of its states.
- A property test applies arbitrary register accesses and signals, saves the I/O APIC, and checks
  that a restored copy behaves in the same way.
- The fuzz target `fuzz/src/registers.rs` includes the registers of the I/O APIC.
- `crates/kiln-vmm/tests/interrupts.rs` runs a small guest on KVM. The guest counts interrupts from
  an I/O APIC pin and from an MSI-X vector, masked and unmasked.

## Design decisions

- [0012](../../docs/decisions/0012-split-irqchip.md): the split irqchip, and masking by
  disconnection
- [0049](../../docs/decisions/0049-what-a-restored-guest-finds.md): one extra interrupt for each
  queue after a restore, because one in flight belongs to no saved state
- [0071](../../docs/decisions/0071-a-server-makes-ready-what-every-vm-needs.md): the cost of routing
  calls in a restore
- [0108](../../docs/decisions/0108-fork-latency.md): all routes in one call
- [0194](../../docs/decisions/0194-interrupts-without-irqfds.md): interrupts without irqfds
