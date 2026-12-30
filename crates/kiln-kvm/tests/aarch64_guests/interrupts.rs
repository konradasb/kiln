//! Tests of the interrupt controller: interrupts with and without an event, and the saved state.

use kiln_hypervisor::{
    DeviceAccess, GicAddresses, Gsi, INTERRUPT_PINS, InterruptControllerState, InterruptMessage,
    InterruptRoute, VcpuStart, VcpuStop, Vm,
};
use kiln_units::GuestAddress;
use vmm_sys_util::eventfd::{EFD_NONBLOCK, EventFd};

use crate::guest::{
    ADDRESSES, Access, DEVICE, DISTRIBUTOR, Guest, POWER_OFF, RAM, REDISTRIBUTOR, Recorder,
    TRANSLATION_SERVICE, write,
};

/// The address of the handler for interrupts. The vector table starts at `RAM + 0x2000`.
const HANDLER: u64 = RAM + 0x2280;

/// The address of the list of register writes for [`WAIT_FOR_INTERRUPT`].
const WRITES: u64 = RAM + 0x4000;

/// Added to an address in the list, selects a write of 32 bits.
const NARROW: u64 = 1;

/// Enables affinity routing and the interrupts of group 1 in the distributor (`GICD_CTLR`).
const ENABLE_DISTRIBUTOR: (u64, u64) = (DISTRIBUTOR + NARROW, 0x12);

/// Performs the writes in a list. An entry of the list has an address and a value. The lowest bit
/// of the address selects a write of 32 bits. The address 0 ends the list.
const PERFORM_WRITES: &[u32] = &[
    0xd2a8_0000, // mov x0, RAM
    0xf288_0000, // movk x0, 0x4000
    0xa8c1_0801, // ldp x1, x2, [x0], 16
    0xb400_00e1, // cbz x1, to the end of the loop
    0x3600_0081, // tbz w1, 0, to the write of 64 bits
    0xd100_0421, // sub x1, x1, 1
    0xb900_0022, // str w2, [x1]
    0x17ff_fffb, // b to ldp
    0xf900_0022, // str x2, [x1]
    0x17ff_fff9, // b to ldp
];

/// Enables the vCPU interface of the interrupt controller for all priorities.
const ENABLE_INTERFACE: &[u32] = &[
    0xd280_0020, // mov x0, 1
    0xd518_cca0, // msr icc_sre_el1, x0
    0xd503_3fdf, // isb
    0xd280_1fe1, // mov x1, 0xff
    0xd518_4601, // msr icc_pmr_el1, x1
    0xd518_cce0, // msr icc_igrpen1_el1, x0
    0xd503_3fdf, // isb
];

/// Enables interrupts, reports this to the device, and waits.
const WAIT_FOR_INTERRUPT: &[u32] = &[
    0xd2a8_0000, // mov x0, RAM
    0xf284_0000, // movk x0, 0x2000
    0xd518_c000, // msr vbar_el1, x0
    0xd503_3fdf, // isb
    0xd280_0020, // mov x0, 1
    0xd2a2_0009, // mov x9, DEVICE
    0xf900_0520, // str x0, [x9, 8]
    0xd503_42ff, // msr daifclr, 2
    0xd503_207f, // wfi
    0x17ff_ffff, // b to wfi
];

/// Writes the ID of the interrupt to the device.
const REPORT_INTERRUPT: &[u32] = &[
    0xd538_cc00, // mrs x0, icc_iar1_el1
    0xf900_0120, // str x0, [x9]
];

/// A device that raises the interrupt when the guest is ready for it.
struct Signal<'a> {
    accesses: Recorder,
    raise: &'a dyn Fn(),
}

impl DeviceAccess for Signal<'_> {
    fn read_port(&self, port: u16, data: &mut [u8]) {
        self.accesses.read_port(port, data);
    }

    fn write_port(&self, port: u16, data: &[u8]) {
        self.accesses.write_port(port, data);
    }

    fn read_memory(&self, address: GuestAddress, data: &mut [u8]) {
        self.accesses.read_memory(address, data);
    }

    fn write_memory(&self, address: GuestAddress, data: &[u8]) {
        self.accesses.write_memory(address, data);
        if address.as_u64() == DEVICE + 8 {
            (self.raise)();
        }
    }

    fn end_interrupt(&self, _vector: u8) {}
}

/// Returns a guest with an interrupt controller. It performs these register writes, and then waits
/// for an interrupt.
fn waiting_guest(writes: &[(u64, u64)]) -> Guest {
    guest_with_writes(writes, WAIT_FOR_INTERRUPT)
}

/// Returns a guest that performs these register writes, enables its vCPU interface, and then
/// executes `code`.
fn guest_with_writes(writes: &[(u64, u64)], code: &[u32]) -> Guest {
    let guest = Guest::new(&[PERFORM_WRITES, ENABLE_INTERFACE, code]);
    guest.load(HANDLER, &[REPORT_INTERRUPT, POWER_OFF]);
    for (index, (address, value)) in writes.iter().enumerate() {
        let entry = WRITES + 16 * u64::try_from(index).unwrap();
        guest.store(entry, *address);
        guest.store(entry + 8, *value);
    }
    guest
}

/// Runs the guest, signals the event when the guest is ready, and returns the ID of the interrupt.
fn interrupt_id(guest: Guest, event: &EventFd) -> u64 {
    raised_interrupt(guest, |_| event.write(1).unwrap())
}

/// Runs the guest, calls `raise` when the guest is ready, and returns the ID of the interrupt.
fn raised_interrupt(guest: Guest, raise: impl Fn(&dyn Vm)) -> u64 {
    let Guest { vm, mut vcpu, .. } = guest;
    let devices = Signal {
        accesses: Recorder::default(),
        raise: &|| raise(&*vm),
    };
    assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::PowerOff);
    let accesses = devices.accesses.into_accesses();
    let [ready, Access::Write(DEVICE, id)] = accesses.as_slice() else {
        unreachable!("{accesses:x?}");
    };
    assert_eq!(*ready, write(DEVICE + 8, 1));
    u64::from_le_bytes(id.as_slice().try_into().unwrap())
}

/// Returns the register writes that enable the shared interrupt of a pin.
fn shared_interrupt(pin: u32) -> [(u64, u64); 6] {
    let router = DISTRIBUTOR + 0x6000 + 8 * u64::from(32 + pin);
    [
        ENABLE_DISTRIBUTOR,
        (DISTRIBUTOR + 0x84 + NARROW, 0xffff_ffff), // GICD_IGROUPR1: all in group 1
        (DISTRIBUTOR + 0xc08 + NARROW, 0xaaaa_aaaa), // GICD_ICFGR2: edge-triggered
        (DISTRIBUTOR + 0xc0c + NARROW, 0xaaaa_aaaa), // GICD_ICFGR3: edge-triggered
        (DISTRIBUTOR + 0x104 + NARROW, 1 << pin),   // GICD_ISENABLER1
        (router, 0),                                // GICD_IROUTER: the first vCPU
    ]
}

#[test]
#[ignore = "needs a lab host"]
fn an_event_raises_a_shared_interrupt() {
    for pin in [0, 5, INTERRUPT_PINS - 1] {
        let id = u64::from(32 + pin);
        let guest = waiting_guest(&shared_interrupt(pin));
        let event = EventFd::new(EFD_NONBLOCK).unwrap();
        // The routes of the pins do not depend on those of the messages.
        if pin == 5 {
            guest.vm.lines().unwrap().set_interrupt_routes(&[]).unwrap();
        }
        guest
            .vm
            .lines()
            .unwrap()
            .connect_interrupt(Gsi(pin), &event)
            .unwrap();
        assert_eq!(interrupt_id(guest, &event), id);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_pin_can_be_raised_without_an_event() {
    for pin in [0, INTERRUPT_PINS - 1] {
        let guest = waiting_guest(&shared_interrupt(pin));
        let id = raised_interrupt(guest, |vm| vm.raise_pin(pin));
        assert_eq!(id, u64::from(32 + pin));
    }
}

/// Stores the tables of the ITS in the guest memory, with one interrupt: event 3 of the device
/// raises the interrupt 8193.
fn translate_messages(guest: &Guest, device_id: u32) {
    let device = u64::from(device_id) << 32;
    let valid = 1 << 63;
    let commands = [
        [0x08 | device, 4, INTERRUPT_TABLE | valid, 0], // MAPD: 32 events
        [0x09, 0, valid, 0],                            // MAPC: collection 0 on vCPU 0
        [0x0a | device, 3 | 8193 << 32, 0, 0],          // MAPTI
    ];
    for (index, word) in commands.as_flattened().iter().enumerate() {
        guest.store(COMMANDS + 8 * u64::try_from(index).unwrap(), *word);
    }
    // The configuration of the interrupt 8193: enabled, in group 1, with priority 0xa0.
    guest.store(CONFIGURATIONS, 0xa3 << 8);
}

/// The table of the devices.
const DEVICE_TABLE: u64 = RAM + 0x1_0000;
/// The table of the interrupt collections.
const COLLECTION_TABLE: u64 = RAM + 0x2_0000;
/// The table of the interrupts of the device.
const INTERRUPT_TABLE: u64 = RAM + 0x3_0000;
/// The configurations of the message-signalled interrupts, from the interrupt 8192.
const CONFIGURATIONS: u64 = RAM + 0x4_0000;
/// The pending message-signalled interrupts.
const PENDING_TABLE: u64 = RAM + 0x6_0000;
/// The commands for the ITS.
const COMMANDS: u64 = RAM + 0x8_0000;

/// Returns the register writes that enable message-signalled interrupts, and let the ITS process
/// the commands of [`translate_messages`].
fn message_signalled_interrupts() -> [(u64, u64); 8] {
    const VALID: u64 = 1 << 63;
    [
        (REDISTRIBUTOR + 0x70, CONFIGURATIONS | 15), // GICR_PROPBASER: IDs of 16 bits
        (REDISTRIBUTOR + 0x78, PENDING_TABLE),       // GICR_PENDBASER
        (REDISTRIBUTOR + NARROW, 1),                 // GICR_CTLR: enable
        (TRANSLATION_SERVICE + 0x100, DEVICE_TABLE | VALID), // GITS_BASER0
        (TRANSLATION_SERVICE + 0x108, COLLECTION_TABLE | VALID), // GITS_BASER1
        (TRANSLATION_SERVICE + 0x80, COMMANDS | VALID), // GITS_CBASER
        (TRANSLATION_SERVICE + NARROW, 1),           // GITS_CTLR: enable
        (TRANSLATION_SERVICE + 0x88, 3 * 32),        // GITS_CWRITER: three commands
    ]
}

/// Returns a route for event 3 of a device to one of the lines after the pins.
fn route(line: u32, device_id: u32) -> InterruptRoute {
    InterruptRoute {
        gsi: Gsi(INTERRUPT_PINS + line),
        message: InterruptMessage {
            address: TRANSLATION_SERVICE + 0x1_0040, // GITS_TRANSLATER
            data: 3,
            device_id,
        },
    }
}

/// The ID of the device that raises message-signalled interrupts.
const DEVICE_ID: u32 = 3 << 3;

#[test]
#[ignore = "needs a lab host"]
fn an_event_raises_the_message_signalled_interrupt_of_a_device() {
    let mut writes = vec![ENABLE_DISTRIBUTOR];
    writes.extend(message_signalled_interrupts());
    let guest = waiting_guest(&writes);
    translate_messages(&guest, DEVICE_ID);
    // The ITS ignores the message of an unknown device, although it has the same address and data.
    let routes = [route(0, DEVICE_ID + 8), route(1, DEVICE_ID)];
    guest
        .vm
        .lines()
        .unwrap()
        .set_interrupt_routes(&routes)
        .unwrap();
    let unknown = EventFd::new(EFD_NONBLOCK).unwrap();
    guest
        .vm
        .lines()
        .unwrap()
        .connect_interrupt(routes[0].gsi, &unknown)
        .unwrap();
    let event = EventFd::new(EFD_NONBLOCK).unwrap();
    guest
        .vm
        .lines()
        .unwrap()
        .connect_interrupt(routes[1].gsi, &event)
        .unwrap();
    unknown.write(1).unwrap();
    assert_eq!(interrupt_id(guest, &event), 8193);
}

#[test]
#[ignore = "needs a lab host"]
fn a_message_can_be_raised_without_an_event() {
    let mut writes = vec![ENABLE_DISTRIBUTOR];
    writes.extend(message_signalled_interrupts());
    let guest = waiting_guest(&writes);
    translate_messages(&guest, DEVICE_ID);
    let id = raised_interrupt(guest, |vm| {
        for device_id in [DEVICE_ID + 8, DEVICE_ID] {
            vm.raise_interrupt(route(0, device_id).message);
        }
    });
    assert_eq!(id, 8193);
}

#[test]
#[ignore = "needs a lab host"]
fn the_interrupt_controller_starts_once_after_the_last_vcpu() {
    let guest = Guest::without_interrupt_controller(&[POWER_OFF]);
    let event = EventFd::new(EFD_NONBLOCK).unwrap();
    assert!(
        guest
            .vm
            .lines()
            .unwrap()
            .connect_interrupt(Gsi(0), &event)
            .is_err()
    );
    let misaligned = GicAddresses {
        distributor: GuestAddress::new(DISTRIBUTOR + 0x1000),
        ..ADDRESSES
    };
    let error = guest.vm.start_interrupt_controller(&misaligned);
    println!("{}", error.unwrap_err());
    let second = guest.vm.create_vcpu(1).unwrap();
    second.initialise(VcpuStart::PoweredOff).unwrap();
    guest.vm.start_interrupt_controller(&ADDRESSES).unwrap();
    assert!(guest.vm.start_interrupt_controller(&ADDRESSES).is_err());
    guest
        .vm
        .lines()
        .unwrap()
        .connect_interrupt(Gsi(0), &event)
        .unwrap();
    assert!(guest.vm.create_vcpu(2).is_err());
}

/// Runs a guest that enables a shared and a message-signalled interrupt, and then stops. Returns
/// the guest, and its state before the run.
fn stopped_guest() -> (Guest, InterruptControllerState) {
    let mut writes = shared_interrupt(PIN).to_vec();
    writes.extend(message_signalled_interrupts());
    let mut guest = guest_with_writes(&writes, POWER_OFF);
    translate_messages(&guest, DEVICE_ID);
    guest
        .vm
        .lines()
        .unwrap()
        .set_interrupt_routes(&[route(0, DEVICE_ID)])
        .unwrap();
    let new = guest
        .vm
        .savable_interrupt_controller()
        .unwrap()
        .save_interrupt_controller()
        .unwrap();
    assert_eq!(guest.run(), []);
    (guest, new)
}

/// The pin of the shared interrupt of [`stopped_guest`].
const PIN: u32 = 7;

#[test]
#[ignore = "needs a lab host"]
fn a_pending_interrupt_is_part_of_the_state() {
    for (gsi, id) in [(PIN, 32 + u64::from(PIN)), (INTERRUPT_PINS, 8193)] {
        let (guest, _) = stopped_guest();
        let event = EventFd::new(EFD_NONBLOCK).unwrap();
        guest
            .vm
            .lines()
            .unwrap()
            .connect_interrupt(Gsi(gsi), &event)
            .unwrap();
        event.write(1).unwrap();
        // KVM can raise the interrupt in another thread. The disconnection waits for this thread.
        guest
            .vm
            .lines()
            .unwrap()
            .disconnect_interrupt(Gsi(gsi), &event)
            .unwrap();
        let state = guest
            .vm
            .savable_interrupt_controller()
            .unwrap()
            .save_interrupt_controller()
            .unwrap();
        let json = serde_json::to_string(&state).unwrap();
        let state = serde_json::from_str(&json).unwrap();

        // The restored guest does not configure its interrupt controller.
        let restored = Guest::with_memory(guest.memory, &[WAIT_FOR_INTERRUPT]);
        restored.start_interrupt_controller();
        restored
            .vm
            .savable_interrupt_controller()
            .unwrap()
            .restore_interrupt_controller(&state)
            .unwrap();
        assert_eq!(
            restored
                .vm
                .savable_interrupt_controller()
                .unwrap()
                .save_interrupt_controller()
                .unwrap(),
            state
        );
        assert_eq!(interrupt_id(restored, &event), id);
    }
}

/// Signals the end of the interrupt 8193, and writes the running priority to the device.
const END_INTERRUPT: &[u32] = &[
    0xd284_0020, // mov x0, 8193
    0xd518_cc20, // msr icc_eoir1_el1, x0
    0xd503_3fdf, // isb
    0xd538_cb60, // mrs x0, icc_rpr_el1
    0xd2a2_0009, // mov x9, DEVICE
    0xf900_0120, // str x0, [x9]
];

#[test]
#[ignore = "needs a lab host"]
fn a_message_signalled_interrupt_can_end_after_a_restore() {
    /// The running priority without an active interrupt.
    const IDLE: u64 = 0xff;
    let mut writes = vec![ENABLE_DISTRIBUTOR];
    writes.extend(message_signalled_interrupts());
    let mut guest = waiting_guest(&writes);
    translate_messages(&guest, DEVICE_ID);
    let routes = [route(0, DEVICE_ID)];
    guest
        .vm
        .lines()
        .unwrap()
        .set_interrupt_routes(&routes)
        .unwrap();
    let event = EventFd::new(EFD_NONBLOCK).unwrap();
    guest
        .vm
        .lines()
        .unwrap()
        .connect_interrupt(routes[0].gsi, &event)
        .unwrap();
    // The guest acknowledges the interrupt, and stops before its end.
    let devices = Signal {
        accesses: Recorder::default(),
        raise: &|| event.write(1).unwrap(),
    };
    assert_eq!(guest.vcpu.run(&devices).unwrap(), VcpuStop::PowerOff);
    let state = guest
        .vm
        .savable_interrupt_controller()
        .unwrap()
        .save_interrupt_controller()
        .unwrap();

    let mut restored = Guest::with_memory(guest.memory, &[END_INTERRUPT, POWER_OFF]);
    restored.start_interrupt_controller();
    restored
        .vm
        .savable_interrupt_controller()
        .unwrap()
        .restore_interrupt_controller(&state)
        .unwrap();
    assert_eq!(restored.run(), [write(DEVICE, IDLE)]);
}

#[test]
#[ignore = "needs a lab host"]
fn a_reset_restores_the_initial_state() {
    let (guest, new) = stopped_guest();
    assert_ne!(
        guest
            .vm
            .savable_interrupt_controller()
            .unwrap()
            .save_interrupt_controller()
            .unwrap(),
        new
    );
    guest.vm.reset_interrupt_controller().unwrap();
    let reset = guest
        .vm
        .savable_interrupt_controller()
        .unwrap()
        .save_interrupt_controller()
        .unwrap();
    let [reset, new] = [reset, new].map(|state| serde_json::to_value(state).unwrap());
    assert_eq!(reset["distributor"], new["distributor"]);
    let vcpu = |state: &serde_json::Value| {
        let mut vcpu = state["vcpus"][0].clone();
        // The first four registers contain the addresses of tables, which a reset does not change.
        vcpu["redistributor"].as_array_mut().unwrap().drain(..4);
        vcpu
    };
    assert_eq!(vcpu(&reset), vcpu(&new));
    // Bit 63 denotes a valid address of a table.
    let registers = reset["translation_service"].as_array().unwrap();
    assert!(
        registers
            .iter()
            .all(|register| register[1].as_u64().unwrap() < 1 << 63)
    );
}

#[test]
#[ignore = "needs a lab host"]
fn an_invalid_state_is_refused() {
    let (guest, new) = stopped_guest();
    let json = serde_json::to_value(&new).unwrap();
    for (pointer, value) in [
        // Another implementer, and a vCPU that does not exist.
        ("/distributor/0", serde_json::json!([8, 0])),
        (
            "/vcpus",
            serde_json::json!([json["vcpus"][0], json["vcpus"][0]]),
        ),
    ] {
        let mut invalid = json.clone();
        *invalid.pointer_mut(pointer).unwrap() = value;
        let invalid = serde_json::from_value(invalid).unwrap();
        let error = guest
            .vm
            .savable_interrupt_controller()
            .unwrap()
            .restore_interrupt_controller(&invalid)
            .unwrap_err();
        println!("{error}");
    }
}
