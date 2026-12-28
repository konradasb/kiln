//! The BARs that firmware assigns to a PCI device of the host.

use std::fs;
use std::ops::Range;

use kiln_lab_files::firmware;
use kiln_spec::HostDeviceSpec;
use kiln_units::PciAddress;
use kiln_vmm::{Action, Vm};

use super::boot_disk::boot_disk;
use super::program::application;
use super::{spec, wait_until};
use crate::host_devices::free_device;
use crate::scratch_file::ScratchFile;

/// The code of a program that prints the first 16 registers in the configuration space of each PCI
/// slot. Each register has eight letters from `a` to `p`, which stand for the hexadecimal digits.
const CODE: &[u8] = &[
    0xfa, // cli
    0xbb, 0x00, 0x00, 0x00, 0x80, // mov ebx, 0x80000000
    // A register.
    0x89, 0xd8, // mov eax, ebx
    0x66, 0xba, 0xf8, 0x0c, // mov dx, 0xcf8
    0xef, // out dx, eax
    0x66, 0xba, 0xfc, 0x0c, // mov dx, 0xcfc
    0xed, // in eax, dx
    0x66, 0xba, 0xf8, 0x03, // mov dx, 0x3f8
    0xb9, 0x08, 0x00, 0x00, 0x00, // mov ecx, 8
    // A digit.
    0xc1, 0xc0, 0x04, // rol eax, 4
    0x89, 0xc6, // mov esi, eax
    0x24, 0x0f, // and al, 0xf
    0x04, b'a', // add al, 'a'
    0xee, // out dx, al
    0x89, 0xf0, // mov eax, esi
    0xff, 0xc9, // dec ecx
    0x75, 0xf0, // jnz to the next digit
    0x83, 0xc3, 0x04, // add ebx, 4
    0xf6, 0xc3, 0x3f, // test bl, 0x3f
    0x75, 0xd3, // jnz to the next register
    0x81, 0xc3, 0xc0, 0x07, 0x00, 0x00, // add ebx, 0x7c0
    0x81, 0xfb, 0x00, 0x00, 0x01, 0x80, // cmp ebx, 0x80010000
    0x75, 0xc5, // jne to the first register of the next slot
    0xb0, 0x04, // mov al, 4
    0xee, // out dx, al
    0xf4, // hlt
    0xeb, 0xfd, // jmp to the halt
];

/// The last character of the program. No firmware prints it.
const END: &str = "\u{4}";

/// The number of registers of a slot in the output.
const REGISTERS: usize = 16;

/// The number of characters of a slot.
const SLOT_LENGTH: usize = REGISTERS * 8;

/// The registers of an empty slot, and the absent ones of a device.
const ABSENT: u32 = u32::MAX;

/// The start of the window for 64-bit BARs: the end of the RAM, but at least 4 GiB.
const WINDOW_START: u64 = 4 << 30;

/// The addresses for 32-bit BARs.
const LOW_WINDOW: Range<u64> = 0xc000_0000..0xe000_0000;

/// Returns the registers of each slot.
fn slots(printed: &str) -> Vec<[u32; REGISTERS]> {
    let (output, _) = printed.rsplit_once(END).unwrap();
    let length = 32 * SLOT_LENGTH;
    let letters = &output.as_bytes()[output.len() - length..];
    let digit = |letter: &u8| u32::from(letter.checked_sub(b'a').unwrap());
    let (slots, _) = letters.as_chunks::<SLOT_LENGTH>();
    let registers = |slot: &[u8; SLOT_LENGTH]| {
        std::array::from_fn(|index| {
            let digits = &slot[index * 8..][..8];
            digits
                .iter()
                .fold(0, |value, letter| value << 4 | digit(letter))
        })
    };
    slots.iter().map(registers).collect()
}

/// Returns the first 16 registers in the configuration space of a device on the host.
fn registers_on_the_host(address: PciAddress) -> [u32; REGISTERS] {
    let space = fs::read(format!("/sys/bus/pci/devices/{address}/config")).unwrap();
    std::array::from_fn(|index| u32::from_le_bytes(*space[index * 4..].first_chunk().unwrap()))
}

/// A memory BAR.
#[derive(Clone, Copy, Debug)]
struct Bar {
    /// The first address.
    start: u64,
    /// Whether the address has 64 bits.
    is_wide: bool,
}

/// Returns the memory BARs in the registers of a device.
fn bars(registers: &[u32; REGISTERS]) -> Vec<Bar> {
    let mut bars = Vec::new();
    let mut rest = registers[4..10].iter();
    while let Some(low) = rest.next() {
        let is_memory = low & 1 == 0;
        let is_wide = is_memory && low & 0b110 == 0b100;
        let high = if is_wide { *rest.next().unwrap() } else { 0 };
        let start = u64::from(high) << 32 | u64::from(low & !0b1111);
        if is_memory && start != 0 {
            bars.push(Bar { start, is_wide });
        }
    }
    bars
}

/// Checks the BARs of all devices after this firmware has started the program.
fn check_bars(name: &str) {
    /// The vendor of the virtio devices.
    const VIRTIO: u32 = 0x1af4;
    let Some((address, _guard)) = free_device() else {
        return;
    };
    let output = ScratchFile::new(&format!("{name}-bars-output"));
    let disk = ScratchFile::new(&format!("{name}-bars-disk"));
    fs::write(disk.path(), boot_disk(&application(CODE))).unwrap();
    let mut spec = spec(&firmware(name), disk.path(), output.path());
    spec.host_devices.push(HostDeviceSpec { id: None, address });
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    wait_until(&mut vm, output.path(), |printed| printed.contains(END));
    vm.kill();

    let on_host = registers_on_the_host(address);
    let slots = slots(&super::printed(output.path()));
    let mut found = None;
    // The first slot has the host bridge.
    for registers in slots.iter().skip(1).filter(|slot| slot[0] != ABSENT) {
        let bars = bars(registers);
        for bar in &bars {
            let is_in_window = if bar.is_wide {
                bar.start >= WINDOW_START
            } else {
                LOW_WINDOW.contains(&bar.start)
            };
            assert!(is_in_window, "{registers:x?}");
        }
        if registers[0] & 0xffff == VIRTIO {
            assert!(bars.iter().all(|bar| !bar.is_wide), "{registers:x?}");
        } else if registers[0] == on_host[0] {
            found = Some(bars);
        }
    }
    assert!(found.is_some(), "{slots:x?}");
    let found = found.unwrap();
    let wide = |bars: Vec<Bar>| bars.into_iter().filter(|bar| bar.is_wide);
    let starts: Vec<_> = wide(found).map(|bar| bar.start).collect();
    assert_eq!(starts.len(), wide(bars(&on_host)).count(), "{starts:x?}");
    // EDK2 and Kiln assign the first address of the window. No device for the tests has a BAR of
    // more than 4 GiB, whose alignment would require another address.
    if let Some(first) = starts.iter().min() {
        assert_eq!(*first, WINDOW_START, "{starts:x?}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn edk2_assigns_64_bit_bars_in_the_window() {
    check_bars("CLOUDHV.fd");
}

#[test]
#[ignore = "needs a lab host"]
fn rust_hypervisor_firmware_keeps_64_bit_bars_in_the_window() {
    check_bars("hypervisor-fw");
}
