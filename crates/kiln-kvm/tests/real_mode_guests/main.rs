//! Tests with minimal guests on KVM. Each guest consists of a few instructions in real mode.
//!
//! A guest ends with a triple fault: it loads an empty interrupt table, and raises an exception.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod debugging;
mod guest;
mod guest_memory;
mod vcpu_states;

use guest::{Access, DEVICE, END, Guest, Recorder};
use kiln_event::Event;
use kiln_hypervisor::{
    Doorbell, DoorbellAddress, DoorbellValue, Gsi, InterruptMessage, InterruptRoute, VcpuStop,
};
use kiln_units::GuestAddress;

#[test]
#[ignore = "needs a lab host"]
fn port_accesses_are_forwarded_one_item_at_a_time() {
    let mut guest = Guest::new(&[
        &[0xba, 0xf8, 0x03], // mov dx, 0x3f8
        &[0xb8, 0x4b, 0x69], // mov ax, 0x694b
        &[0xee],             // out dx, al
        &[0xef],             // out dx, ax
        &[0xbe, 0x00, 0x10], // mov si, 0x1000
        &[0xb9, 0x02, 0x00], // mov cx, 2
        &[0xf3, 0x6f],       // rep outsw
        &[0xe5, 0x70],       // in ax, 0x70
        &[0xa3, 0x00, 0x30], // mov [0x3000], ax
        &[0xe4, 0x99],       // in al, 0x99
        &[0xa2, 0x02, 0x30], // mov [0x3002], al
        END,
    ]);
    let write = |bytes: &[u8]| Access::PortWrite(0x3f8, bytes.to_vec());
    assert_eq!(
        guest.run(),
        [
            write(&[0x4b]),
            write(&[0x4b, 0x69]),
            write(&[0xba, 0xf8]),
            write(&[0x03, 0xb8]),
            Access::PortRead(0x70, 2),
            Access::PortRead(0x99, 1),
        ]
    );
    let answers: [u8; 3] = guest.memory.read(GuestAddress::new(0x3000)).unwrap();
    assert_eq!(answers, [0x5a, 0x5a, 0xff]);
}

#[test]
#[ignore = "needs a lab host"]
fn accesses_outside_ram_are_forwarded_to_devices() {
    let mut guest = Guest::new(&[
        &[0xc7, 0x06, 0x00, 0x80, 0x34, 0x12], // mov word [0x8000], 0x1234
        &[0xa0, 0x04, 0x80],                   // mov al, [0x8004]
        &[0xa2, 0x00, 0x30],                   // mov [0x3000], al
        END,
    ]);
    assert_eq!(
        guest.run(),
        [
            Access::MemoryWrite(DEVICE.into(), vec![0x34, 0x12]),
            Access::MemoryRead(0x8004, 1),
        ]
    );
    let answer: u8 = guest.memory.read(GuestAddress::new(0x3000)).unwrap();
    assert_eq!(answer, 0x5a);
}

#[test]
#[ignore = "needs a lab host"]
fn a_doorbell_signals_only_its_event() {
    let mut guest = Guest::new(&[
        &[0xc7, 0x06, 0x00, 0x80, 0x01, 0x00], // mov word [0x8000], 1
        &[0xc7, 0x06, 0x00, 0x80, 0x02, 0x00], // mov word [0x8000], 2
        &[0xe6, 0x80],                         // out 0x80, al
        END,
    ]);
    let events = [(); 3].map(|()| Event::new().unwrap());
    let memory = DoorbellAddress::Memory(GuestAddress::new(DEVICE.into()));
    let doorbells = [
        (memory, DoorbellValue::U16(1)),
        (memory, DoorbellValue::U16(3)),
        (DoorbellAddress::Port(0x80), DoorbellValue::Any),
    ]
    .map(|(address, value)| Doorbell { address, value });
    let controller = guest.vm.clone().doorbells().unwrap();
    for (doorbell, event) in doorbells.into_iter().zip(&events) {
        controller.add_doorbell(doorbell, event).unwrap();
        assert!(controller.add_doorbell(doorbell, event).is_err());
    }

    let not_rung = Access::MemoryWrite(DEVICE.into(), vec![2, 0]);
    assert_eq!(guest.run(), [not_rung]);
    let signalled = events.each_ref().map(Event::take);
    assert_eq!(signalled, [true, false, true]);
    for (doorbell, event) in doorbells.into_iter().zip(&events) {
        controller.remove_doorbell(doorbell, event).unwrap();
        assert!(controller.remove_doorbell(doorbell, event).is_err());
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_signalled_event_interrupts_the_guest() {
    let mut guest = Guest::new(&[
        &[0x66, 0xc7, 0x06, 0xf0, 0x00, 0xff, 0x01, 0x00, 0x00], // mov dword [0xf0], 0x1ff
        &[0xfb],                                                 // sti
        &[0xf4],                                                 // hlt
        &[0xeb, 0xfd],                                           // jmp to hlt
    ]);
    // The data segment points to the local APIC, which the code enables.
    let mut system = guest.vcpu.system_registers().unwrap();
    system.ds.base = 0xfee0_0000;
    guest.vcpu.set_system_registers(&system).unwrap();

    // The handler of vector 0x40 is at 0x1800. It writes to a port, and ends the guest.
    let handler = GuestAddress::new(0x1800);
    let vector_entry = GuestAddress::new(0x40 * 4);
    guest
        .memory
        .write(vector_entry, &[0x00_u8, 0x18, 0, 0])
        .unwrap();
    let end = [0x2e, 0x0f, 0x01, 0x1e, 0x00, 0x20, 0xcc]; // lidt [cs:0x2000]; int3
    let code = [&[0xe6, 0x42][..], &end].concat(); // out 0x42, al
    guest.memory.write_bytes(handler, &code).unwrap();

    let event = Event::new().unwrap();
    let message = InterruptMessage {
        address: 0xfee0_0000,
        data: 0x40,
        device_id: 0,
    };
    let gsi = Gsi(30);
    guest
        .vm
        .lines()
        .unwrap()
        .set_interrupt_routes(&[InterruptRoute { gsi, message }])
        .unwrap();
    guest
        .vm
        .lines()
        .unwrap()
        .connect_interrupt(gsi, &event)
        .unwrap();

    let accesses = std::thread::scope(|scope| {
        let vcpu = &mut guest.vcpu;
        let running = scope.spawn(move || {
            let devices = Recorder::default();
            assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::TripleFault);
            devices.0.into_inner().unwrap()
        });
        // An interrupt is lost if it arrives before the guest has enabled the APIC.
        while !running.is_finished() {
            event.signal();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        running.join().unwrap()
    });
    assert!(matches!(accesses.as_slice(), [Access::PortWrite(0x42, _)]));
    guest
        .vm
        .lines()
        .unwrap()
        .disconnect_interrupt(gsi, &event)
        .unwrap();
}
