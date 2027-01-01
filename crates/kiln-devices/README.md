# kiln-devices

Platform devices: serial port, real-time clocks, power button, power control, i8042, pvpanic
and the hotplug of PCI devices and vCPUs.

**Used by** `kiln-vmm` · **Uses** `kiln-bus`, `kiln-units` · **Any host** · **No `unsafe`**

## The problem

A guest kernel expects a few devices that it can use before it has found a bus or loaded a driver.
They print its first messages, and reset the machine or turn it off. These devices are simple and
slow. The boot log of a Linux guest is 17,675 bytes, and printing it on the serial port takes half
of the run: a guest that boots and turns itself off takes 290 ms with a serial console, and 144 ms
without one (median of 30 interleaved runs each, 1 vCPU, by a script on an Intel Pentium J5040).

## Background: devices at I/O ports and at addresses

An x86 processor has a second address space of 65,536 **I/O ports**, with its own instructions. A
guest that executes `out 0x3f8, al` leaves guest mode with a **VM exit**. KVM passes the port and
the value to the VMM, which emulates the device and lets the vCPU continue. An exit to the VMM costs
microseconds, and the serial port needs at least two for each byte: one to read whether the port is
ready, and one to write the byte.

An aarch64 processor has no I/O ports. All its devices have **memory-mapped registers** (MMIO), at
guest addresses without RAM. An access to such an address also causes an exit. Arm publishes simple
devices for this purpose, the **PrimeCell** family: PL031 is a real-time clock, and PL061 is a
controller for eight GPIO lines. An aarch64 guest finds these devices through its device tree.

virtio devices avoid this cost through queues in shared memory. They carry all bulk data, and the
devices of this crate only do what must work without a driver for virtio.

| Device | x86-64 | aarch64 | Purpose |
|---|---|---|---|
| 16550A serial port | ports 0x3f8 to 0x3ff | MMIO | console, in both directions |
| Real-time clock | MC146818, ports 0x70 and 0x71 | PL031, or with hotplug a device of Kiln for EFI, MMIO | date and time of the host |
| Power button | ACPI, in `kiln-acpi` | PL061, MMIO, or with hotplug ACPI | the host asks the guest to shut down |
| i8042 keyboard controller | port 0x64 | none | command 0xfe resets the machine |
| ACPI sleep registers | ports 0x600 and 0x601 | none | sleep state 5 turns the machine off |
| ACPI timer | port 0x608, only with firmware | none | EDK2 measures time with it |
| pvpanic | port 0x505 | MMIO | the guest kernel reports a panic |
| Slot controller | ports 0x610 to 0x61b, optional | MMIO, optional | new and removed PCI devices |
| Processor controller | ports from 0x700, optional | MMIO, optional | new and removed vCPUs |

An aarch64 guest resets the machine and turns it off with a call to the firmware (PSCI), which KVM
handles. The MMIO addresses are in `kiln-vmm`.

## How it works

A vCPU thread that exits calls the device directly through `kiln-bus`. While it runs device code,
its guest makes no progress, so **no device may block**. Devices therefore only pass events on,
through traits that `kiln-vmm` implements:

```mermaid
flowchart LR
    subgraph vCPU thread
        S[serial port]
        K[i8042]
        P[ACPI sleep registers]
        N[pvpanic]
    end
    S -->|byte| B[output buffer] --> C[console thread: terminal, file, clients]
    C -->|input, up to 16 bytes| S
    K -->|reset| V[thread that owns the VM]
    P -->|power off| V
    N -->|panic| V
```

- **The serial port** has the 16-byte receive FIFO of the real chip. Output leaves at once, so the
  port always reports that it is ready. Loopback mode works, because Linux uses it to detect the
  port.
- **`OutputBuffer`** separates the vCPU from a slow terminal. If it is full, it drops the oldest
  bytes and counts them, because the last lines before a crash matter most.
- **The clock** returns the same time for 500 ms after a guest starts to read it. The guest reads
  seconds, minutes and hours one by one, and they must belong together. A snapshot contains this
  time and the selected register, because the guest can be between two of these reads.
- **pvpanic** sets a flag at the first report after a boot, and tells the thread that owns the VM.
  The guest can still write a crash dump. If it resets the machine afterwards, `kiln-vmm` reads the
  flag to tell a crash from a reboot.
- **The slot controller** has three registers with a bit for each PCI slot. The guest reads the new
  devices and the requested removals, and writes the devices that it has released. Only the first
  release since the last visit of the VM's thread causes an event, so a guest that repeats the write
  cannot fill the memory of the host.
- **The processor controller** has a register for each vCPU, which states whether the guest may use
  the vCPU. A request for fewer vCPUs sets a flag in the registers of the last ones, and the guest
  releases each of them with a write. A release without a request has no effect, so the guest cannot
  cause more than one event for each request. The first vCPU cannot be released.
- **The power button of aarch64** is line 3 of the GPIO controller. Linux waits for 5 ms after the
  interrupt, and then reads the level of the line. The button is released by this read, so the
  device needs no timer, and a slow guest cannot miss the press.

A snapshot contains the state of the serial port, the power button and the two hotplug controllers.
The other devices have no state that is worth saving.

## How it fails

- **The guest writes invalid values**: unknown registers and values are ignored, and reads return
  zero or 0xff. No access can fail.
- **The guest prints faster than anyone reads**: it loses its oldest output, and the console shows
  how many bytes are missing. `serial.rate_limit` in the spec limits the output per second.
- **The guest never reads its input**: the serial port accepts 16 bytes, and the rest stays with the
  console thread.
- **The guest reports a panic that did not happen**: its own VM is reported as crashed. Nothing else
  is affected.

## Compared with Firecracker and Cloud Hypervisor

| | Kiln | Firecracker | Cloud Hypervisor |
|---|---|---|---|
| Serial output | buffered, written by another thread | written by the vCPU thread | written by the vCPU thread |
| Power off on x86-64 | ACPI | no | ACPI |
| Shutdown request on x86-64 | ACPI power button | Ctrl-Alt-Del through the i8042 | ACPI power button |
| Shutdown request on aarch64 | PL061 power button | PL061 power button | PL061 and ACPI power buttons |
| Real-time clock on x86-64 | yes | no | yes |
| pvpanic | ACPI device, always present | no | PCI device, optional |

The power button of x86-64 has no registers, so it is not in this crate: `kiln-acpi` describes it,
and `kiln-vmm` raises its interrupt.

## Code map

| File | Contents |
|---|---|
| `serial.rs` | the serial port, its state, and the traits for its peer and its interrupt |
| `serial/registers.rs` | the registers of a 16550A and their bits |
| `output_buffer.rs` | the buffer between a vCPU and the console thread |
| `clock.rs` | the real-time clock of x86-64 |
| `efi_clock.rs` | the clock of aarch64 with ACPI, which the function of [`kiln-efi`](../kiln-efi/README.md) reads |
| `acpi_timer.rs` | the ACPI timer |
| `keyboard_controller.rs` | the reset command of the i8042 |
| `power_control.rs` | the ACPI sleep registers |
| `panic_device.rs` | pvpanic |
| `slot_controller.rs` | the registers for the hotplug of PCI devices |
| `processor_controller.rs` | the registers for the hotplug of vCPUs |
| `prime_cell.rs` | 32-bit registers and the identification of PrimeCell devices |
| `prime_cell/clock.rs` | the real-time clock of aarch64 (PL031) |
| `prime_cell/power_button.rs` | the power button of aarch64 (PL061) |
| `registers.rs` | multi-byte accesses to devices with one-byte registers |

## Tests

```bash
cargo test -p kiln-devices
```

- Unit tests are next to the code. A property test saves and restores the serial port between
  arbitrary accesses.
- The fuzz target `registers` in `fuzz/src/registers.rs` accesses all devices in arbitrary order.
- Tests with real guests are in `crates/kiln-vmm/tests/linux_guests/lifecycle.rs`.

## Design decisions

- [0017](../../docs/decisions/0017-what-the-acpi-tables-say.md): the ACPI tables that describe these
  devices
- [0033](../../docs/decisions/0033-clients-of-a-console.md): clients of the console
- [0036](../../docs/decisions/0036-the-power-button.md): the power button
- [0201](../../docs/decisions/0201-uefi-firmware.md): the ACPI timer
- [0104](../../docs/decisions/0104-guest-panic-reports.md) and
  [0142](../../docs/decisions/0142-immediate-panic-reports.md): guest panic reports
- [0135](../../docs/decisions/0135-pci-hotplug.md): PCI hotplug
- [0137](../../docs/decisions/0137-vcpu-hotplug.md): vCPU hotplug
