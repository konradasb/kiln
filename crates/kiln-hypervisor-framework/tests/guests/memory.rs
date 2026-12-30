//! Memory of the guest that is read-only, small, or removed later.

use kiln_hypervisor::{Hypervisor, RegisterId};
use kiln_hypervisor_framework::HypervisorFramework;
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::guest::{Access, DEVICE, Guest, RAM, Recorder, guest_code, power_off, write};

guest_code! {
    /// Writes to the device, reads its answer, and reports the answer in another register of it.
    fn write_and_read() {
        "mov x9, #0x20000000"
        "mov x1, #7"
        "str x1, [x9, #8]"
        "ldr x1, [x9, #8]"
        "str x1, [x9, #0x7000]"
    }

    /// Reports the first words of two pages, and reads that of a third one.
    fn read_two_pages() {
        "mov x9, #0x20000000"
        "ldr x1, [x9]"
        "str x1, [x9, #0x7000]"
        "ldr x1, [x9, #0x1000]"
        "str x1, [x9, #0x7000]"
        "ldr x1, [x9, #0x2000]"
    }
}

/// The address of the report, which has no memory in any test.
const RESULT: u64 = DEVICE + 0x7000;

/// Returns memory at the address of the device, whose second word is 5.
fn memory_at_device() -> GuestMemory {
    let range = RamRange {
        start: GuestAddress::new(DEVICE),
        size: ByteSize::from_kib(16),
    };
    let memory = GuestMemory::new(&[range], Backing::Private).unwrap();
    memory.write(GuestAddress::new(DEVICE + 8), &5_u64).unwrap();
    memory
}

/// Runs the guest again from its first instruction.
fn run_again(guest: &mut Guest) -> Vec<Access> {
    let start = RegisterId::PROGRAM_COUNTER;
    guest.vcpu().set_register(start, RAM).unwrap();
    guest.run()
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_write_to_read_only_memory_reaches_the_device() {
    let mut guest = Guest::new(&[write_and_read(), power_off()]);
    let page = memory_at_device();
    guest.vm.add_read_only_memory(&page).unwrap();
    // The first access of the page is the write.
    let written = write(DEVICE + 8, 7);
    assert_eq!(guest.run(), [written.clone(), write(RESULT, 5)]);

    guest.vm.remove_read_only_memory(&page).unwrap();
    let from_device = write(RESULT, 0x8786_8584_8382_8180);
    let read = Access::Read(DEVICE + 8, 8);
    assert_eq!(run_again(&mut guest), [written, read, from_device]);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn memory_can_be_added_and_removed() {
    let mut guest = Guest::new(&[write_and_read(), power_off()]);
    let memory = memory_at_device();
    guest.vm.add_memory(&memory).unwrap();
    assert_eq!(guest.run(), [write(RESULT, 7)]);
    let value: u64 = memory.read(GuestAddress::new(DEVICE + 8)).unwrap();
    assert_eq!(value, 7);

    let range = memory.boot_ranges().next().unwrap();
    guest.vm.unplug_memory(range).unwrap();
    assert!(guest.vm.unplug_memory(range).is_err());
    assert_eq!(run_again(&mut guest).len(), 3);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_part_of_a_host_page_can_be_added() {
    let mut guest = Guest::new(&[read_two_pages(), power_off()]);
    let memory = memory_at_device();
    let second_page = RamRange {
        start: GuestAddress::new(DEVICE + 0x1000),
        size: ByteSize::from_kib(4),
    };
    memory.write(second_page.start, &6_u64).unwrap();
    guest.vm.plug_memory(&memory, second_page).unwrap();
    let expected = [
        Access::Read(DEVICE, 8),
        write(RESULT, 0x8786_8584_8382_8180),
        write(RESULT, 6),
        Access::Read(DEVICE + 0x2000, 8),
    ];
    assert_eq!(guest.run(), expected);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn ranges_cannot_overlap() {
    let guest = Guest::new(&[power_off()]);
    guest.vm.add_memory(&memory_at_device()).unwrap();
    assert!(guest.vm.add_memory(&memory_at_device()).is_err());
    assert!(guest.vm.add_read_only_memory(&guest.memory).is_err());
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn the_memory_outlives_the_owner_of_the_vm() {
    let guest = Guest::new(&[write_and_read(), power_off()]);
    guest.vm.add_memory(&memory_at_device()).unwrap();
    let Guest {
        vcpu,
        vm,
        memory,
        turn: _turn,
    } = guest;
    drop((vm, memory));
    // The vCPU keeps the VM alive, and a process can have only one.
    let hypervisor = HypervisorFramework::open().unwrap();
    assert!(hypervisor.create_vm().is_err());
    let mut vcpu = vcpu.unwrap();
    let devices = Recorder::default();
    vcpu.run(&devices).unwrap();
    assert_eq!(devices.into_accesses(), [write(RESULT, 7)]);
    drop(vcpu);
    hypervisor.create_vm().unwrap();
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_frozen_copy_does_not_receive_later_writes_of_the_guest() {
    let mut guest = Guest::new(&[write_and_read(), power_off()]);
    let memory = memory_at_device();
    guest.vm.add_memory(&memory).unwrap();
    let word = GuestAddress::new(DEVICE + 8);
    let mut copies = Vec::new();
    for value in [5_u64, 7, 7] {
        guest.vm.prepare_memory_copy().unwrap();
        copies.push((memory.frozen_copy().unwrap().unwrap(), value));
        // The guest still has its memory, and writes 7.
        assert_eq!(run_again(&mut guest), [write(RESULT, 7)]);
        assert_eq!(memory.read::<u64>(word).unwrap(), 7);
    }
    for (copy, value) in copies {
        assert_eq!(copy.read::<u64>(word).unwrap(), value);
    }
}
