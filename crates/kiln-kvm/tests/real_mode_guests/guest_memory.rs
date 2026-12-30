//! Tests of the memory of a VM: written pages, read-only memory and plugged blocks.

use kiln_hypervisor::{Hypervisor, HypervisorError};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::guest::{Access, DEVICE, END, Guest, MORE_RAM};

#[test]
#[ignore = "needs a lab host"]
fn written_pages_are_recorded() {
    let code: &[&[u8]] = &[
        &[0xc6, 0x06, 0x00, 0x30, 0x01], // mov byte [0x3000], 1
        &[0xc6, 0x06, 0xff, 0x5f, 0x01], // mov byte [0x5fff], 1
        END,
    ];
    let mut guest = Guest::new(code);
    assert!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .is_err()
    );
    guest
        .vm
        .written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    guest.run();
    let written = guest
        .vm
        .written_page_recorder()
        .unwrap()
        .take_written_pages()
        .unwrap();
    assert_eq!(written.len(), 1);
    // The guest only reads the pages with its code and the empty table (bits 1 and 2), so the
    // result may or may not contain them.
    assert_eq!(written[0].pages[0] & !0b110, 0b10_1000);
    assert_eq!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .unwrap()[0]
            .pages,
        [0]
    );
    guest
        .vm
        .written_page_recorder()
        .unwrap()
        .stop_tracking_written_pages()
        .unwrap();
    assert!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .is_err()
    );
}

#[test]
#[ignore = "needs a lab host"]
fn only_writes_to_read_only_memory_are_forwarded() {
    let code: &[&[u8]] = &[
        &[0xa0, 0x04, 0x80],             // mov al, [0x8004]
        &[0xa2, 0x00, 0x30],             // mov [0x3000], al
        &[0xc6, 0x06, 0x05, 0x80, 0x01], // mov byte [0x8005], 1
        END,
    ];
    let page = RamRange {
        start: GuestAddress::new(DEVICE.into()),
        size: ByteSize::from_kib(4),
    };
    let shown = GuestMemory::new(&[page], Backing::Private).unwrap();
    let byte = GuestAddress::new(0x8004);
    shown.write(byte, &[0x77_u8, 0]).unwrap();

    let mut guest = Guest::new(code);
    guest.vm.add_read_only_memory(&shown).unwrap();
    assert!(guest.vm.add_read_only_memory(&shown).is_err());
    // The recording of written pages covers only RAM.
    guest
        .vm
        .written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    let write = Access::MemoryWrite(0x8005, vec![1]);
    assert_eq!(guest.run(), std::slice::from_ref(&write));
    assert_eq!(
        guest
            .vm
            .written_page_recorder()
            .unwrap()
            .take_written_pages()
            .unwrap()
            .len(),
        1
    );
    let answer: u8 = guest.memory.read(GuestAddress::new(0x3000)).unwrap();
    assert_eq!(answer, 0x77);
    assert_eq!(shown.read::<[u8; 2]>(byte).unwrap(), [0x77, 0]);

    let mut guest = Guest::new(code);
    guest.vm.add_read_only_memory(&shown).unwrap();
    guest.vm.remove_read_only_memory(&shown).unwrap();
    assert!(guest.vm.remove_read_only_memory(&shown).is_err());
    assert_eq!(guest.run(), [Access::MemoryRead(0x8004, 1), write]);
}

#[test]
#[ignore = "needs a lab host"]
fn memory_remains_mapped_until_the_last_vcpu_is_dropped() {
    let mut guest = Guest::new(&[&[0xe6, 0x42], END]); // out 0x42, al
    let empty = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(4),
    };
    guest.memory = GuestMemory::new(&[empty], Backing::Memfd).unwrap();
    let overlapping = guest.vm.add_memory(&guest.memory);
    assert!(matches!(overlapping, Err(HypervisorError::Refused { .. })));
    guest.vm = Kvm::open().unwrap().create_vm().unwrap().into();
    assert_eq!(guest.run().len(), 1);
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_can_access_only_plugged_blocks() {
    let mut guest = Guest::new(&[
        &[0xb8, 0x00, 0x10],             // mov ax, 0x1000
        &[0x8e, 0xc0],                   // mov es, ax
        &[0x26, 0xa2, 0x05, 0x00],       // mov es:[0x0005], al
        &[0x26, 0xc6, 0x06, 0x07, 0x00], // mov byte es:[0x0007], 9
        &[0x09],
        &[0x26, 0xa0, 0x05, 0x10], // mov al, es:[0x1005]
        END,
    ]);
    let block = |address| RamRange {
        start: GuestAddress::new(address),
        size: MORE_RAM.block_size,
    };
    let (first, second) = (block(0x1_0000), block(0x1_1000));
    let vm = &guest.vm;
    assert!(vm.plug_memory(&guest.memory, first).is_err());
    vm.written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    for block in [first, second] {
        guest.memory.plug(block).unwrap();
        vm.plug_memory(&guest.memory, block).unwrap();
    }
    vm.unplug_memory(second).unwrap();
    assert!(vm.unplug_memory(second).is_err());
    guest.memory.unplug(second).unwrap();

    assert_eq!(guest.run(), [Access::MemoryRead(0x1_1005, 1)]);
    let written = GuestAddress::new(0x1_0007);
    assert_eq!(guest.memory.read::<u8>(written).unwrap(), 9);
    // Writes are also recorded in memory that was plugged later.
    let written = guest
        .vm
        .written_page_recorder()
        .unwrap()
        .take_written_pages()
        .unwrap();
    let pages = written.iter().find(|written| written.range == first);
    assert_eq!(pages.unwrap().pages, [1]);
}
