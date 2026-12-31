//! The record of the pages that a guest writes.

use kiln_hypervisor::{RegisterId, VcpuStart, VcpuStop, Vm, WrittenPageRecorder};
use kiln_memory::{Backing, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::guest::{ADDRESSES, DEVICE, Guest, RAM, RunningVcpu, guest_code, power_off};

guest_code! {
    /// Reads page 32 of the RAM, and writes to pages 33 and 100 with instructions that the
    /// processor describes differently.
    fn read_and_write_pages() {
        "adr x9, #0"
        "and x9, x9, #0xffffffff00000000"
        "add x10, x9, #0x20, lsl #12"
        "ldr x1, [x10]"
        "add x10, x9, #0x21, lsl #12"
        "stp x1, x1, [x10, #0x100]"
        "add x10, x9, #0x64, lsl #12"
        "ldr w2, [x10]"
        "add w2, w2, #1"
        "str w2, [x10]"
    }

    /// Increments a number in each of the pages from 128 to 191, 200 times. Then reports the sum.
    fn increment_in_64_pages() {
        "mov x9, #0x100000000"
        "add x9, x9, #0x80, lsl #12"
        "mov x5, #200"
        "1: mov x4, #64"
        "mov x10, x9"
        "2: ldr x1, [x10]"
        "add x1, x1, #1"
        "str x1, [x10]"
        "add x10, x10, #1, lsl #12"
        "subs x4, x4, #1"
        "b.ne 2b"
        "subs x5, x5, #1"
        "b.ne 1b"
    }

    /// Writes to the same address forever.
    fn write_forever() {
        "mov x9, #0x100000000"
        "add x9, x9, #0x80, lsl #12"
        "1: str x9, [x9]"
        "b 1b"
    }
}

/// Returns the recorder of a VM.
fn recorder(vm: &dyn Vm) -> &dyn WrittenPageRecorder {
    vm.written_page_recorder().unwrap()
}

/// Returns the numbers of the written pages of each range since the last call.
fn written(vm: &dyn Vm) -> Vec<(u64, Vec<u64>)> {
    let ranges = recorder(vm).take_written_pages().unwrap();
    let numbered = ranges.into_iter().map(|written| {
        let pages = (0_u64..).step_by(64).zip(written.pages);
        let pages = pages.flat_map(|(first, word)| {
            let bits = (0..64).filter(move |bit| word >> bit & 1 == 1);
            bits.map(move |bit| first + bit)
        });
        (written.range.start.as_u64(), pages.collect())
    });
    numbered.collect()
}

/// Runs the guest again from its first instruction.
fn run_again(guest: &mut Guest) {
    let start = RegisterId::PROGRAM_COUNTER;
    guest.vcpu().set_register(start, RAM).unwrap();
    guest.run();
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn each_page_with_a_write_is_recorded_once() {
    let mut guest = Guest::new(&[read_and_write_pages(), power_off()]);
    let vm = guest.vm.clone();
    assert!(recorder(&*vm).take_written_pages().is_err());
    run_again(&mut guest);
    recorder(&*vm).track_written_pages().unwrap();
    assert_eq!(written(&*vm), [(RAM, vec![])]);
    for _ in 0..3 {
        run_again(&mut guest);
        run_again(&mut guest);
        assert_eq!(written(&*vm), [(RAM, vec![33, 100])]);
        assert_eq!(written(&*vm), [(RAM, vec![])]);
    }
    let count: u32 = guest
        .memory
        .read(GuestAddress::new(RAM + 0x6_4000))
        .unwrap();
    assert_eq!(count, 7, "each repeated write takes effect once");

    run_again(&mut guest);
    // A new start discards the record.
    recorder(&*vm).track_written_pages().unwrap();
    assert_eq!(written(&*vm), [(RAM, vec![])]);
    recorder(&*vm).stop_tracking_written_pages().unwrap();
    run_again(&mut guest);
    assert!(recorder(&*vm).take_written_pages().is_err());
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn the_record_remains_after_a_copy_of_the_memory() {
    let mut guest = Guest::new(&[read_and_write_pages(), power_off()]);
    let vm = guest.vm.clone();
    recorder(&*vm).track_written_pages().unwrap();
    run_again(&mut guest);
    vm.prepare_memory_copy().unwrap();
    assert_eq!(written(&*vm), [(RAM, vec![33, 100])]);
    run_again(&mut guest);
    vm.prepare_memory_copy().unwrap();
    // The guest can write to the same pages again.
    run_again(&mut guest);
    assert_eq!(written(&*vm), [(RAM, vec![33, 100])]);
}

#[test]
#[ignore = "needs Hypervisor.framework"]
fn plugged_memory_is_recorded_too() {
    let mut guest = Guest::new(&[
        &0xd2a4_0009_u32.to_le_bytes(), // mov x9, #0x20000000
        &0xf900_0529_u32.to_le_bytes(), // str x9, [x9, #8]
        power_off(),
    ]);
    let vm = guest.vm.clone();
    recorder(&*vm).track_written_pages().unwrap();
    let range = RamRange {
        start: GuestAddress::new(DEVICE),
        size: ByteSize::from_kib(16),
    };
    let memory = GuestMemory::new(&[range], Backing::Private).unwrap();
    vm.plug_memory(&memory, range).unwrap();
    run_again(&mut guest);
    assert_eq!(written(&*vm), [(RAM, vec![]), (DEVICE, vec![0])]);
    vm.unplug_memory(range).unwrap();
    assert_eq!(written(&*vm), [(RAM, vec![])]);
}

/// A copy of all recorded pages must be complete, although the guest runs on two processors while
/// the record is read. This is how a live migration copies the memory.
#[test]
#[ignore = "needs Hypervisor.framework"]
fn no_write_of_a_running_guest_is_lost() {
    for _ in 0..20 {
        let mut guest =
            Guest::without_interrupt_controller(&[increment_in_64_pages(), power_off()]);
        let vm = guest.vm.clone();
        vm.start_interrupt_controller(&ADDRESSES).unwrap();
        recorder(&*vm).track_written_pages().unwrap();
        let running = guest.run_on_thread();
        let mut copy = vec![0_u64; 256];
        let mut copy_written = |memory: &GuestMemory| {
            for (_, pages) in written(&*vm) {
                for page in pages {
                    let address = GuestAddress::new(RAM + page * 0x1000);
                    copy[usize::try_from(page).unwrap()] = memory.read(address).unwrap();
                }
            }
        };
        for _ in 0..500 {
            copy_written(&guest.memory);
        }
        running.join();
        copy_written(&guest.memory);
        assert_eq!(copy[128..192], [200; 64]);
    }
}

/// After each read of the record, both vCPUs fail to write. The second one finds that the first one
/// has already received the access.
#[test]
#[ignore = "needs Hypervisor.framework"]
fn two_vcpus_can_write_to_the_same_address() {
    let mut guest = Guest::without_interrupt_controller(&[write_forever()]);
    let vm = guest.vm.clone();
    let second = vm.create_vcpu(1).unwrap();
    second.initialise(VcpuStart::Running).unwrap();
    let start = RegisterId::PROGRAM_COUNTER;
    second.set_register(start, RAM).unwrap();
    guest.start_interrupt_controller();
    recorder(&*vm).track_written_pages().unwrap();
    let vcpus = [guest.run_on_thread(), RunningVcpu::start(second)];
    for _ in 0..20_000 {
        recorder(&*vm).take_written_pages().unwrap();
    }
    for vcpu in vcpus {
        assert_eq!(vcpu.interrupt(), (VcpuStop::Interrupted, vec![]));
    }
}

/// Whenever the record ends, the vCPU can have failed to write to a page that it can write again.
#[test]
#[ignore = "needs Hypervisor.framework"]
fn a_record_can_start_and_end_while_the_guest_writes() {
    let mut guest = Guest::without_interrupt_controller(&[write_forever()]);
    let vm = guest.vm.clone();
    guest.start_interrupt_controller();
    let vcpu = guest.run_on_thread();
    for _ in 0..20_000 {
        recorder(&*vm).track_written_pages().unwrap();
        recorder(&*vm).stop_tracking_written_pages().unwrap();
    }
    assert_eq!(vcpu.interrupt(), (VcpuStop::Interrupted, vec![]));
}
