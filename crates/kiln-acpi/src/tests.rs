//! Tests that parse the tables like a guest.

use kiln_cpu_caches::{Cache, CacheKind, CacheSharing};
use kiln_memory::{Backing, x86_64_layout};
use kiln_units::ByteSize;

use super::*;

/// Returns the hardware of a PC with two vCPUs.
fn pc_hardware() -> PcHardware {
    PcHardware {
        vcpu_count: 2,
        io_apic: 0xfec0_0000,
        reset: ResetPort {
            port: 0x64,
            value: 0xfe,
        },
        power: PowerPorts {
            control: 0x600,
            status: 0x601,
            off: 5,
        },
    }
}

/// Returns a platform like that of an x86-64 VM.
fn platform() -> Platform {
    let range = |start, size| BusRange { start, size };
    Platform {
        architecture: Architecture::X86_64(pc_hardware()),
        pci: PciAddresses {
            configuration: range(0xe000_0000, 1 << 20),
            bars: range(0xc000_0000, 0x2000_0000),
            large_bars: None,
        },
        devices: vec![PlatformDevice {
            name: "COM1",
            hardware_id: "PNP0501",
            registers: Registers::Ports(range(0x3f8, 8)),
            interrupt: Some(4),
        }],
        power_button: 5,
        identity: IdentityAddresses {
            clock: range(0xfeb0_0000, 0x1000),
            generation: range(0xfeb0_1000, 16),
            interrupt: 6,
        },
        slots: None,
        pins: Vec::new(),
        processors: None,
    }
}

/// Returns the hotplug of vCPUs, of which one is usable at boot.
fn processor_hotplug(registers: Registers) -> ProcessorHotplug {
    ProcessorHotplug {
        registers,
        interrupt: 7,
        usable_at_boot: 1,
    }
}

fn memory() -> GuestMemory {
    let layout = x86_64_layout(ByteSize::from_mib(2));
    GuestMemory::new(&layout, Backing::Memfd).unwrap()
}

/// Reads bytes, and verifies that their sum is zero.
fn read(memory: &GuestMemory, address: u64, size: usize) -> Vec<u8> {
    let mut bytes = vec![0; size];
    let address = GuestAddress::new(address);
    memory.read_bytes(address, &mut bytes).unwrap();
    let sum = bytes.iter().copied().fold(0, u8::wrapping_add);
    assert_eq!(sum, 0, "wrong checksum at {address}");
    bytes
}

fn number(bytes: &[u8]) -> u64 {
    let mut number = [0; 8];
    number[..bytes.len()].copy_from_slice(bytes);
    u64::from_le_bytes(number)
}

/// Reads a table with the size from its header.
fn read_table(memory: &GuestMemory, address: u64) -> Vec<u8> {
    let size: u32 = memory.read(GuestAddress::new(address + 4)).unwrap();
    read(memory, address, size.try_into().unwrap())
}

/// Writes the tables of a platform, and reads them all, starting from the root pointer.
fn tables(platform: &Platform) -> Vec<Vec<u8>> {
    let memory = memory();
    let root = write(&memory, PC_AREA, platform).unwrap().as_u64();
    assert_eq!(root % 16, 0);
    // The first part has a separate checksum.
    assert_eq!(read(&memory, root, 20)[..8], *b"RSD PTR ");
    let list = read_table(&memory, number(&read(&memory, root, 36)[24..32]));
    assert_eq!(list[..4], *b"XSDT");
    let mut tables: Vec<_> = list[36..]
        .chunks(8)
        .map(|address| read_table(&memory, number(address)))
        .collect();
    let namespace = number(&tables[0][140..148]);
    tables.push(read_table(&memory, namespace));
    tables
}

#[test]
fn a_guest_finds_all_tables_from_the_root() {
    let tables = tables(&platform());
    let signatures: Vec<_> = tables.iter().map(|table| &table[..4]).collect();
    assert_eq!(signatures, [b"FACP", b"APIC", b"MCFG", b"DSDT"]);
    let fixed = &tables[0];
    assert_eq!(fixed.len(), 276);
    // An 8-bit register at port 0x64.
    assert_eq!(
        fixed[116..129],
        [1, 8, 0, 1, 0x64, 0, 0, 0, 0, 0, 0, 0, 0xfe]
    );
    for (offset, port) in [(244, 0x00), (256, 0x01)] {
        let register = &fixed[offset..offset + 12];
        assert_eq!(register, [1, 8, 0, 1, port, 6, 0, 0, 0, 0, 0, 0]);
    }
    // Devices at I/O ports, no VGA, and no power management of PCI Express links.
    assert_eq!(fixed[109..111], [0b1_0101, 0]);
    let pci = &tables[2];
    assert_eq!(number(&pci[44..52]), 0xe000_0000);
    assert_eq!(pci[52..56], [0; 4]);
}

#[test]
fn interrupts_are_events_of_devices() {
    let namespace = tables(&platform()).pop().unwrap();
    let has = |part: &[u8]| namespace.windows(part.len()).any(|window| window == part);
    assert!(has(b"PWRB\x08_HID\x0dPNP0C0C\0"));
    // An exclusive, edge-triggered interrupt.
    assert!(has(&[0x89, 6, 0, 3, 1, 5, 0, 0, 0]));
    assert!(has(&[0x89, 6, 0, 3, 1, 6, 0, 0, 0]));
    assert!(has(b"\x93\x68\x0a\x05\x86PWRB\x0a\x80"));
    assert!(has(b"\x93\x68\x0a\x06\x86VCLK\x0a\x80\x86VGEN\x0a\x80"));
}

#[test]
fn devices_have_ports_interrupts_and_buses() {
    let namespace = tables(&platform()).pop().unwrap();
    let has = |part: &[u8]| namespace.windows(part.len()).any(|window| window == part);
    // Eight fixed ports, and an exclusive, edge-triggered interrupt.
    assert!(has(
        b"\x47\x01\xf8\x03\xf8\x03\x01\x08\x89\x06\x00\x03\x01\x04\0\0\0\x79"
    ));
    // Bus 0, and no other one.
    assert!(has(b"\x88\x0d\0\x02\x0c\0\0\0\0\0\0\0\0\0\x01\0\x8a"));
}

#[test]
fn pins_have_routes_to_interrupts() {
    let without = tables(&platform()).concat();
    assert!(!without.windows(4).any(|name| name == b"_PRT"));
    let platform = Platform {
        pins: vec![PinRoute {
            slot: 3,
            interrupt: 19,
        }],
        ..platform()
    };
    // A package with one row of four integers: the address, the pin, no link, and the interrupt.
    let table = [
        &b"\x08_PRT\x12\x19\x01\x12\x16\x04"[..],
        b"\x0c\xff\xff\x03\x00",
        b"\x0c\x00\x00\x00\x00",
        b"\x0c\x00\x00\x00\x00",
        b"\x0c\x13\x00\x00\x00",
    ]
    .concat();
    let with = tables(&platform).concat();
    assert!(with.windows(table.len()).any(|bytes| bytes == table));
}

#[test]
fn slots_have_registers_and_events() {
    let without = tables(&platform()).pop().unwrap();
    let slots = SlotRegisters {
        registers: Registers::Ports(BusRange {
            start: 0x610,
            size: 12,
        }),
        interrupt: 7,
    };
    let with = tables(&Platform {
        slots: Some(slots),
        ..platform()
    });
    let with = with.last().unwrap();
    let has = |table: &[u8], part: &[u8]| table.windows(part.len()).any(|window| window == part);
    let expected: [&[u8]; 7] = [
        // The registers at the ports.
        b"\x5b\x80SLTR\x01\x0b\x10\x06\x0a\x0c",
        b"\x5b\x81\x15SLTR\x03INSR\x20REQR\x20EJCT\x20",
        // The last slot, and its ejection.
        b"SL31\x08_ADR\x0c\0\0\x1f\0\x08_SUN\x0c\x1f\0\0\0",
        b"_EJ0\x01\x70\x0c\0\0\0\x80EJCT",
        // The notices of a new device and of a requested removal.
        b"\xa0\x10\x7b\x60\x0c\x02\0\0\0\0\x86SL01\x0a\x01",
        b"\xa0\x10\x7b\x61\x0c\x02\0\0\0\0\x86SL01\x0a\x03",
        // The interrupt calls the method.
        b"\x93\x68\x0a\x07\x5c\x2f\x03_SB_PCI0SCAN",
    ];
    for part in expected {
        assert!(has(with, part), "{part:02x?}");
        assert!(!has(&without, part));
    }
}

#[test]
fn vcpus_have_registers_and_events() {
    let without = tables(&platform());
    let registers = Registers::Ports(BusRange {
        start: 0x700,
        size: 2,
    });
    let with = tables(&Platform {
        processors: Some(processor_hotplug(registers)),
        ..platform()
    });
    // The second vCPU can become usable later.
    assert_eq!(
        without[1][56..],
        [0, 8, 0, 0, 1, 0, 0, 0, 0, 8, 1, 1, 1, 0, 0, 0]
    );
    assert_eq!(
        with[1][56..],
        [0, 8, 0, 0, 1, 0, 0, 0, 0, 8, 1, 1, 2, 0, 0, 0]
    );
    let has = |table: &[u8], part: &[u8]| table.windows(part.len()).any(|window| window == part);
    let expected: [&[u8]; 6] = [
        b"\x5b\x80CPUR\x01\x0b\x00\x07\x0a\x02",
        b"CPUR\x01R000\x08R001\x08",
        // The status depends on the register.
        b"_STA\x00\x70R001\x60\xa0\x0f\x7b\x60\x0c\x01\0\0\0\0\xa4\x0c\x0f\0\0\0\xa4\x0c\0\0\0\0",
        // The driver finds a usable local APIC.
        b"_MAT\x11\x0e\x0c\x08\0\0\0\0\x08\x01\x01\x01\0\0\0",
        b"_EJ0\x01\x70\x0c\x08\0\0\0R001",
        // The interrupt calls the method.
        b"\x93\x68\x0a\x07\x5c\x2f\x02_SB_CSCN",
    ];
    for part in expected {
        assert!(has(&with[3], part), "{part:02x?}");
        assert!(!has(&without[3], part));
    }
    // The first vCPU cannot be removed.
    assert!(!has(&with[3], b"\x08\0\0\0R000"));
}

#[test]
fn a_guest_finds_the_identity_of_its_machine() {
    let namespace = tables(&platform()).pop().unwrap();
    let has = |part: &[u8]| namespace.windows(part.len()).any(|window| window == part);
    assert!(has(b"VCLK\x08_HID\x0dAMZNC10C\0"));
    // A read-only page.
    let mut page = vec![0x8a, 43, 0, 0, 0xd, 2];
    for field in [0_u64, 0xfeb0_0000, 0xfeb0_0fff, 0, 0x1000] {
        page.extend(field.to_le_bytes());
    }
    assert!(has(&page));
    assert!(has(b"VGEN\x08_HID\x0dVMGENCTR\0"));
    assert!(has(b"_CID\x0dVM_Gen_Counter\0"));
    assert!(has(b"ADDR\x12\x0c\x02\x0c\x00\x10\xb0\xfe\x0c\0\0\0\0"));
}

#[test]
fn every_vcpu_has_an_entry_that_its_id_fits_in() {
    let platform = with_pc_hardware(|hardware| hardware.vcpu_count = 300);
    let interrupts = &tables(&platform)[1];
    // The address of the local APIC.
    assert_eq!(number(&interrupts[36..40]), 0xfee0_0000);
    assert_eq!(
        interrupts[44..56],
        [1, 12, 0, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]
    );
    let mut entries = &interrupts[56..];
    for id in 0..300 {
        let size = usize::from(entries[1]);
        let (entry, rest) = entries.split_at(size);
        let (actual, flags) = match entry[0] {
            0 => (number(&entry[3..4]), number(&entry[4..8])),
            _ => (number(&entry[4..8]), number(&entry[8..12])),
        };
        assert_eq!(
            (entry[0], actual, flags),
            (if id < 255 { 0 } else { 9 }, id, 1)
        );
        entries = rest;
    }
    assert_eq!(entries, []);
}

/// Returns a platform whose hardware is changed.
fn with_pc_hardware(change: impl FnOnce(&mut PcHardware)) -> Platform {
    let mut hardware = pc_hardware();
    change(&mut hardware);
    Platform {
        architecture: Architecture::X86_64(hardware),
        ..platform()
    }
}

#[test]
fn what_the_tables_cannot_say_is_an_error() {
    let too_many = with_pc_hardware(|hardware| hardware.vcpu_count = 10_000);
    let result = write(&memory(), PC_AREA, &too_many);
    assert!(
        matches!(result, Err(AcpiError::TooLarge { .. })),
        "{result:?}"
    );

    let mut no_such_port = platform();
    no_such_port.devices[0].registers = Registers::Ports(BusRange {
        start: 0x1_0000,
        size: 8,
    });
    let mut no_bus = platform();
    no_bus.pci.configuration.size = 0x1000;
    let mut no_such_interrupt = platform();
    no_such_interrupt.identity.interrupt = 256;
    for platform in [
        no_such_interrupt,
        with_pc_hardware(|hardware| hardware.io_apic = 1 << 32),
        no_such_port,
        with_pc_hardware(|hardware| hardware.reset.port = 0x1_0000),
        no_bus,
        with_pc_hardware(|hardware| hardware.power.status = 0x1_0000),
    ] {
        let result = write(&memory(), PC_AREA, &platform);
        assert!(
            matches!(result, Err(AcpiError::AddressOutOfReach { .. })),
            "{result:?}"
        );
    }
}

/// Returns a platform like that of an aarch64 VM with hotplug.
fn arm_platform() -> Platform {
    let range = |start, size| BusRange { start, size };
    Platform {
        architecture: Architecture::Aarch64(ArmHardware {
            // The highest bit is a constant of the register.
            vcpus: vec![0x8000_0000, 0x8000_0101],
            caches: Vec::new(),
            interrupt_controller: GicAddresses {
                distributor: range(0x800_0000, 0x1_0000),
                redistributors: range(0x1000_0000, 0x4_0000),
                message_controller: MessageController::TranslationService { start: 0x808_0000 },
            },
        }),
        devices: vec![PlatformDevice {
            name: "COM1",
            hardware_id: "PNP0501",
            registers: Registers::Memory(range(0x900_0000, 8)),
            interrupt: Some(32),
        }],
        slots: Some(SlotRegisters {
            registers: Registers::Memory(range(0x905_0000, 12)),
            interrupt: 35,
        }),
        ..platform()
    }
}

#[test]
fn an_arm_guest_has_a_gic_and_psci() {
    let tables = tables(&arm_platform());
    let signatures: Vec<_> = tables.iter().map(|table| &table[..4]).collect();
    let expected = [b"FACP", b"APIC", b"MCFG", b"GTDT", b"IORT", b"DSDT"];
    assert_eq!(signatures, expected);
    let sizes: Vec<_> = tables[3..5].iter().map(Vec::len).collect();
    assert_eq!(sizes, [104, 48 + 24 + 56]);
    // PSCI through HVC, and no registers for reset and power-off.
    let fixed = &tables[0];
    assert_eq!(fixed[129..131], [3, 0]);
    assert_eq!(fixed[116..129], [0; 13]);
    assert_eq!(fixed[244..268], [0; 24]);

    let mut entries = &tables[1][44..];
    let mut found = Vec::new();
    while !entries.is_empty() {
        let (entry, rest) = entries.split_at(entries[1].into());
        found.push(match entry[0] {
            // The ID in the namespace, and the affinity.
            11 => (11, number(&entry[8..12]), number(&entry[68..76])),
            12 => (12, number(&entry[20..21]), number(&entry[8..16])),
            14 => (14, number(&entry[12..16]), number(&entry[4..12])),
            kind => (kind, number(&entry[4..8]), number(&entry[8..16])),
        });
        entries = rest;
    }
    let expected = [
        (11, 0, 0),
        (11, 1, 0x101),
        (12, 3, 0x800_0000),
        (14, 0x4_0000, 0x1000_0000),
        (15, 0, 0x808_0000),
    ];
    assert_eq!(found, expected);
}

#[test]
fn an_arm_guest_knows_its_timers_and_the_way_of_messages() {
    let tables = tables(&arm_platform());
    // Each timer has a level-triggered interrupt, and runs while its vCPU is idle.
    let timers = tables[3][48..80].chunks(8);
    let timers = timers.map(|timer| (number(&timer[..4]), number(&timer[4..])));
    let expected = [(29, 0b100), (30, 0b100), (27, 0b100), (26, 0b100)];
    assert_eq!(timers.collect::<Vec<_>>(), expected);

    let routing = &tables[4];
    // The version of the specification that the layout of the nodes follows.
    assert_eq!(routing[8], 5);
    let position = |bytes: &[u8]| usize::try_from(number(bytes)).unwrap();
    let service = position(&routing[40..44]);
    assert_eq!(routing[service], 0);
    let bus = service + position(&routing[service + 1..service + 3]);
    assert_eq!(routing[bus], 2);
    // All requester IDs of the PCI bus map to the same device IDs of the translation service.
    let mapping = &routing[bus + position(&routing[bus + 12..bus + 16])..];
    let mapping: Vec<_> = mapping.chunks(4).map(position).collect();
    assert_eq!(mapping, [0, 0xffff, 0, service, 0]);
}

#[test]
fn an_arm_guest_can_receive_messages_through_a_frame() {
    let mut platform = arm_platform();
    let Architecture::Aarch64(hardware) = &mut platform.architecture else {
        unreachable!("the platform is one of aarch64");
    };
    hardware.interrupt_controller.message_controller = MessageController::Frame {
        start: 0x808_0000,
        first_interrupt: 64,
        interrupt_count: 0x103,
    };
    let tables = tables(&platform);
    assert!(tables.iter().all(|table| &table[..4] != b"IORT"));
    let frame = [
        [13, 24, 0, 0, 0, 0, 0, 0],
        [0, 0, 8, 8, 0, 0, 0, 0],
        [1, 0, 0, 0, 3, 1, 64, 0],
    ];
    assert_eq!(tables[1][tables[1].len() - 24..], frame.concat());
}

/// Returns three levels of caches. The last one is shared.
fn caches() -> Vec<CacheLevel> {
    let cache = |kind, kib, sets| Cache {
        kind,
        size: ByteSize::from_kib(kib),
        line_size: ByteSize::from_bytes(64),
        sets,
    };
    let level = |caches, sharing| CacheLevel { caches, sharing };
    let first = vec![
        cache(CacheKind::Data, 64, Some(256)),
        cache(CacheKind::Instructions, 32, Some(128)),
    ];
    // macOS does not describe the sets.
    let second = vec![cache(CacheKind::Unified, 1024, None)];
    // 1,024 ways, which do not fit in the field of the table.
    let last = vec![cache(CacheKind::Unified, 8192, Some(128))];
    vec![
        level(first, CacheSharing::Private),
        level(second, CacheSharing::Private),
        level(last, CacheSharing::AllVcpus),
    ]
}

#[test]
fn an_arm_guest_knows_the_caches_of_its_vcpus() {
    let mut platform = arm_platform();
    let Architecture::Aarch64(hardware) = &mut platform.architecture else {
        unreachable!();
    };
    hardware.caches = caches();
    let tables = tables(&platform);
    let table = &tables[5];
    assert_eq!(table[..4], *b"PPTT");
    let numbers = |start: usize| {
        let entry = &table[start..start + usize::from(table[start + 1])];
        entry[4..].chunks(4).map(number).collect::<Vec<_>>()
    };
    let positions = |numbers: &[u64]| -> Vec<usize> {
        let references = numbers.iter().map(|number| usize::try_from(*number));
        references.map(Result::unwrap).collect()
    };
    // The type, the size in KiB, the sets, the ways and the line size of a cache, and the position
    // of the next level.
    let cache = |start: usize| {
        assert_eq!(table[start..start + 2], [1, 24]);
        let numbers = numbers(start);
        let ways = (numbers[0] & 1 << 2 != 0).then_some(table[start + 20]);
        let next = positions(&numbers[1..2])[0];
        let sets = (numbers[0] & 1 << 1 != 0).then_some(numbers[3]);
        assert_eq!(numbers[0] & !0b110, 0b101_0001);
        assert_eq!(table[start + 22..start + 24], [64, 0]);
        let kind = table[start + 21] >> 2;
        ((kind, numbers[2] >> 10, sets, ways), next)
    };

    // The shared cache is the first entry, and the package the second one.
    let package = 36 + 24;
    assert_eq!(cache(36), ((2, 8192, Some(128), None), 0));
    assert_eq!(numbers(package), [0b1_0001, 0, 0, 1, 36]);
    let mut vcpu = package + 24 + 3 * 24;
    for index in 0..2 {
        let numbers = numbers(vcpu);
        assert_eq!(numbers[..4], [0b1010, 60, index, 2]);
        let own = positions(&numbers[4..]);
        let (data, second) = cache(own[0]);
        assert_eq!(data, (0, 64, Some(256), Some(4)));
        assert_eq!(cache(own[1]), ((1, 32, Some(128), Some(4)), second));
        assert_eq!(cache(second), ((2, 1024, None, None), 0));
        vcpu += 28;
    }
    assert_eq!(table.len(), vcpu);
}

#[test]
fn devices_of_an_arm_guest_have_registers_in_memory() {
    let namespace = tables(&arm_platform()).pop().unwrap();
    let expected: [&[u8]; 4] = [
        b"\x5b\x80SLTR\x00\x0c\0\0\x05\x09\x0a\x0c",
        b"C001\x08_HID\x0dACPI0007\0\x08_UID\x0c\x01\0\0\0",
        b"\x93\x68\x0a\x23\x5c\x2f\x03_SB_PCI0SCAN",
        b"\x08_CCA\x0c\x01\0\0\0",
    ];
    for part in expected {
        assert!(
            namespace.windows(part.len()).any(|window| window == part),
            "{part:02x?}"
        );
    }
    // The power-off state belongs to the registers of a PC.
    assert!(!namespace.windows(4).any(|window| window == b"_S5_"));
}

#[test]
fn an_arm_guest_knows_vcpus_that_are_not_usable_yet() {
    let registers = Registers::Memory(BusRange {
        start: 0x906_0000,
        size: 2,
    });
    let tables = tables(&Platform {
        processors: Some(processor_hotplug(registers)),
        ..arm_platform()
    });
    // The flags of the vCPUs: enabled, and online capable.
    let flags = [0, 1].map(|index| tables[1][44 + index * 82 + 12]);
    assert_eq!(flags, [1, 8]);
    // The second vCPU always exists, and its register states whether it is enabled.
    let status =
        b"_STA\x00\x70R001\x60\xa0\x0f\x7b\x60\x0c\x01\0\0\0\0\xa4\x0c\x0f\0\0\0\xa4\x0c\x0d\0\0\0";
    let namespace = &tables[5];
    assert!(namespace.windows(status.len()).any(|part| part == status));
}

#[test]
fn the_host_bridge_has_a_window_above_the_ram_if_there_is_one() {
    // The fields of the descriptor: granularity, first address, last address, offset, size.
    let window: Vec<u8> = [0, 1 << 38, (1 << 39) - 1, 0, 1 << 38]
        .iter()
        .flat_map(|field: &u64| field.to_le_bytes())
        .collect();
    let contains_window = |platform: &Platform| {
        let namespace = namespace::table(platform).unwrap();
        namespace.windows(window.len()).any(|part| part == window)
    };
    let mut platform = platform();
    assert!(!contains_window(&platform));
    platform.pci.large_bars = Some(BusRange {
        start: 1 << 38,
        size: 1 << 38,
    });
    assert!(contains_window(&platform));
}
