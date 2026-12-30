//! Tests of files in the memory of minimal guests on KVM. The guests run in long mode, because the
//! files are above 4 GiB.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

use std::fs::{self, File};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::Mutex;

use kiln_hypervisor::{
    DeviceAccess, GeneralRegisters, HostFeatures, Hypervisor, Segment, SystemRegisters, Vcpu,
    VcpuStop, Vm,
};
use kiln_kvm::Kvm;
use kiln_memory::{Backing, FileAccess, FileToAttach, GuestMemory, RamRange};
use kiln_units::{ByteSize, GuestAddress};
use rustix::fs::{MemfdFlags, memfd_create};

/// The address of the guest code.
const CODE: GuestAddress = GuestAddress::new(0x1000);

/// The address of the byte that the guest copies out of a file.
const RESULT: GuestAddress = GuestAddress::new(0x2800);

/// The address of the attached file.
const FILE: u64 = 5 << 30;

/// The number of the first writable byte of the file in the code.
const WRITTEN: u64 = 0x1234;

/// Copies the first byte of the file to [`RESULT`], and increments it in the file at [`WRITTEN`].
/// Ends with a triple fault.
const CODE_BYTES: &[u8] = &[
    0xa0, 0x00, 0x00, 0x00, 0x40, 0x01, 0x00, 0x00, 0x00, // mov al, [FILE]
    0xa2, 0x00, 0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // mov [RESULT], al
    0xfe, 0xc0, // inc al
    0xa2, 0x34, 0x12, 0x00, 0x40, 0x01, 0x00, 0x00, 0x00, // mov [FILE + WRITTEN], al
    0x0f, 0x01, 0x1c, 0x25, 0x00, 0x20, 0x00, 0x00, // lidt [0x2000]
    0xcc, // int3
];

/// Records the writes of a guest to devices.
#[derive(Default)]
struct Writes(Mutex<Vec<(u64, Vec<u8>)>>);

impl DeviceAccess for Writes {
    fn read_port(&self, _port: u16, _data: &mut [u8]) {}

    fn write_port(&self, _port: u16, _data: &[u8]) {}

    fn read_memory(&self, _address: GuestAddress, _data: &mut [u8]) {}

    fn write_memory(&self, address: GuestAddress, data: &[u8]) {
        let mut writes = self.0.lock().unwrap();
        writes.push((address.as_u64(), data.to_vec()));
    }

    fn end_interrupt(&self, _vector: u8) {}
}

/// Returns a file of 2 MiB that starts with this byte.
fn file(first: u8) -> File {
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    file.set_len(2 << 20).unwrap();
    file.write_all_at(&[first], 0).unwrap();
    file
}

/// Returns the attachment of a file at the first free address, which is [`FILE`].
fn to_attach(file: &File, access: FileAccess) -> FileToAttach<'_> {
    FileToAttach {
        file,
        size: ByteSize::from_mib(2),
        access,
        start: None,
    }
}

/// Returns 32 KiB of RAM with the code, page tables and a file. The page tables map the RAM and the
/// file at their physical addresses.
fn memory(file: &File, access: FileAccess) -> GuestMemory {
    /// The bits P and R/W of a page table entry.
    const TABLE: u64 = 0b11;
    /// The bits P, R/W and PS of an entry for a page of 2 MiB.
    const PAGE: u64 = 0b1000_0011;
    let ram = RamRange {
        start: GuestAddress::new(0),
        size: ByteSize::from_kib(32),
    };
    let memory = GuestMemory::new(&[ram], Backing::Private).unwrap();
    memory.attach_files(&[to_attach(file, access)]).unwrap();
    memory.write_bytes(CODE, CODE_BYTES).unwrap();
    let entries = [
        (0x3000, 0x4000 | TABLE),
        (0x4000, 0x5000 | TABLE),
        (0x4000 + 5 * 8, 0x6000 | TABLE),
        (0x5000, PAGE),
        (0x6000, FILE | PAGE),
    ];
    for (address, entry) in entries {
        memory.write(GuestAddress::new(address), &entry).unwrap();
    }
    memory
}

/// Returns a VM with this memory, and a vCPU in long mode at the start of the code.
fn vm(memory: &GuestMemory) -> (Box<dyn Vm>, Box<dyn Vcpu>) {
    let kvm = Kvm::open().unwrap();
    let vm = kvm.create_vm().unwrap();
    vm.add_memory(memory).unwrap();
    vm.add_attached_files(&memory.attached_files()).unwrap();
    let vcpu = vm.create_vcpu(0).unwrap();
    // Without this, KVM refuses long mode.
    vcpu.set_cpuid(&kvm.supported_cpuid().unwrap()).unwrap();
    let segment = |attributes| Segment {
        base: 0,
        limit: u32::MAX,
        selector: 8,
        attributes,
    };
    let system = vcpu.system_registers().unwrap();
    let data = segment(0xc93);
    vcpu.set_system_registers(&SystemRegisters {
        cs: segment(0xa9b),
        ds: data,
        es: data,
        fs: data,
        gs: data,
        ss: data,
        cr0: 0x8000_0011,
        cr3: 0x3000,
        cr4: 0x20,
        efer: 0x500,
        ..system
    })
    .unwrap();
    vcpu.set_general_registers(&GeneralRegisters {
        rip: CODE.as_u64(),
        rflags: 2,
        ..Default::default()
    })
    .unwrap();
    (vm, vcpu)
}

/// Runs the guest to its end, and returns its writes to devices.
fn run(vcpu: &mut dyn Vcpu) -> Vec<(u64, Vec<u8>)> {
    let devices = Writes::default();
    assert_eq!(vcpu.run(&devices).unwrap(), VcpuStop::TripleFault);
    devices.0.into_inner().unwrap()
}

/// Returns the byte of the file that the guest writes.
fn written(file: &File) -> u8 {
    let mut byte = [0];
    file.read_exact_at(&mut byte, WRITTEN).unwrap();
    byte[0]
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_writes_to_a_file_through_memory() {
    let file = file(7);
    let memory = memory(&file, FileAccess::ReadWrite);
    let (vm, mut vcpu) = vm(&memory);
    vm.written_page_recorder()
        .unwrap()
        .track_written_pages()
        .unwrap();
    assert_eq!(run(&mut *vcpu), []);
    assert_eq!(memory.read::<u8>(RESULT).unwrap(), 7);
    assert_eq!(written(&file), 8);
    // Only the writes to RAM are recorded.
    assert_eq!(
        vm.written_page_recorder()
            .unwrap()
            .take_written_pages()
            .unwrap()
            .len(),
        1
    );
}

#[test]
#[ignore = "needs a lab host"]
fn a_write_to_a_read_only_file_is_forwarded() {
    let file = file(7);
    let memory = memory(&file, FileAccess::ReadOnly);
    let (_vm, mut vcpu) = vm(&memory);
    assert_eq!(run(&mut *vcpu), [(FILE + WRITTEN, vec![8])]);
    assert_eq!(memory.read::<u8>(RESULT).unwrap(), 7);
    assert_eq!(written(&file), 0);
}

/// Cloud Hypervisor unmapped the file while a vCPU could still access it (GHSA-3r3x-6hgg-2m38).
#[test]
#[ignore = "needs a lab host"]
fn an_attached_file_remains_mapped_until_the_last_vcpu_is_dropped() {
    let file = file(7);
    let memory = memory(&file, FileAccess::ReadWrite);
    let (vm, mut vcpu) = vm(&memory);
    drop(vm);
    drop(memory);
    assert_eq!(run(&mut *vcpu), []);
    assert_eq!(written(&file), 8);
}

/// The same applies to a file that is removed while the guest runs: it can no longer reach the
/// file, and the mapping is released.
#[test]
#[ignore = "needs a lab host"]
fn a_file_is_added_and_removed_while_a_vcpu_exists() {
    let [first, second] = [7, 9].map(file);
    let memory = memory(&first, FileAccess::ReadWrite);
    let (vm, mut vcpu) = vm(&memory);
    let attached = memory.attached_files().remove(0);
    memory.detach_file(&attached);
    vm.remove_attached_file(&attached).unwrap();
    assert!(vm.remove_attached_file(&attached).is_err());
    let inode = first.metadata().unwrap().ino().to_string();
    let is_mapped = || {
        let maps = fs::read_to_string("/proc/self/maps").unwrap();
        maps.lines()
            .any(|line| line.split_whitespace().nth(4) == Some(&inode))
    };
    assert!(is_mapped());
    // This was the last user.
    drop(attached);
    assert!(!is_mapped());

    let attached = memory.attach_files(&[to_attach(&second, FileAccess::ReadWrite)]);
    vm.add_attached_files(&attached.unwrap()).unwrap();
    assert_eq!(run(&mut *vcpu), []);
    assert_eq!(memory.read::<u8>(RESULT).unwrap(), 9);
    assert_eq!((written(&first), written(&second)), (0, 10));
}

#[test]
#[ignore = "needs a lab host"]
fn accesses_to_a_removed_file_are_forwarded() {
    let file = file(7);
    let memory = memory(&file, FileAccess::ReadWrite);
    let (vm, mut vcpu) = vm(&memory);
    let attached = memory.attached_files().remove(0);
    vm.remove_attached_file(&attached).unwrap();
    // The read finds no device and returns 0xff, which the guest increments.
    assert_eq!(run(&mut *vcpu), [(FILE + WRITTEN, vec![0])]);
    assert_eq!(written(&file), 0);
}
