//! Tests that parse the flattened device tree.

use kiln_cpu_caches::{Cache, CacheKind, CacheSharing};
use kiln_units::{ByteSize, GuestAddress};
use proptest::prelude::*;

use super::*;
use crate::tree::{Node, Property};

/// Reads the numbers and strings of a device tree.
struct Reader<'a> {
    structure: &'a [u8],
    strings: &'a [u8],
}

impl Reader<'_> {
    fn number(&mut self) -> u32 {
        let (number, rest) = self.structure.split_first_chunk().unwrap();
        self.structure = rest;
        u32::from_be_bytes(*number)
    }

    /// Reads bytes and their padding.
    fn bytes(&mut self, length: usize) -> Vec<u8> {
        let (padded, rest) = self.structure.split_at(length.next_multiple_of(4));
        self.structure = rest;
        let (bytes, padding) = padded.split_at(length);
        assert!(padding.iter().all(|byte| *byte == 0));
        bytes.to_vec()
    }

    /// Reads a node after its start mark.
    fn node(&mut self) -> Node {
        let mut node = Node::new(string(self.structure));
        self.bytes(node.name.len() + 1);
        loop {
            match self.number() {
                1 => node.children.push(self.node()),
                2 => return node,
                3 => {
                    // The specification does not permit properties after child nodes.
                    assert_eq!(node.children, []);
                    let length = usize::try_from(self.number()).unwrap();
                    let name = usize::try_from(self.number()).unwrap();
                    node.properties.push(Property {
                        name: string(&self.strings[name..]),
                        value: self.bytes(length),
                    });
                }
                mark => unreachable!("unknown mark {mark}"),
            }
        }
    }
}

/// Returns the string at the start of `bytes`, up to its terminating zero.
fn string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|byte| *byte == 0).unwrap();
    String::from_utf8(bytes[..end].to_vec()).unwrap()
}

/// Parses a flattened device tree.
fn decode(blob: &[u8]) -> Node {
    let field = |index: usize| {
        let field = blob[index * 4..].first_chunk().unwrap();
        u32::from_be_bytes(*field)
    };
    let offset = |index| usize::try_from(field(index)).unwrap();
    assert_eq!((field(0), field(5), field(6)), (0xd00d_feed, 17, 16));
    assert_eq!(offset(1), blob.len());
    // The list of reserved memory is aligned to 8 bytes, and ends with 16 zero bytes.
    assert_eq!(offset(4) % 8, 0);
    assert_eq!(blob[offset(4)..offset(2)], [0; 16]);
    let mut reader = Reader {
        structure: &blob[offset(2)..][..offset(9)],
        strings: &blob[offset(3)..][..offset(8)],
    };
    assert_eq!(reader.number(), 1);
    let root = reader.node();
    assert_eq!(reader.number(), 9);
    assert_eq!(reader.structure, []);
    root
}

/// Returns arbitrary trees. Many of their properties have the same name.
fn trees() -> impl Strategy<Value = Node> {
    let property = ("[a-c]{1,3}", prop::collection::vec(any::<u8>(), 0..9))
        .prop_map(|(name, value)| Property { name, value });
    let node =
        ("[a-z@0-9]{0,9}", prop::collection::vec(property, 0..5)).prop_map(|(name, properties)| {
            Node {
                name,
                properties,
                children: Vec::new(),
            }
        });
    node.prop_recursive(4, 32, 4, |children| {
        (children.clone(), prop::collection::vec(children, 0..4)).prop_map(
            |(mut node, children)| {
                node.children = children;
                node
            },
        )
    })
}

proptest! {
    #[test]
    fn a_decoded_tree_is_the_original(tree in trees()) {
        prop_assert_eq!(decode(&blob::encode(&tree).unwrap()), tree);
    }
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
    let third = vec![cache(CacheKind::Unified, 8192, Some(8192))];
    vec![
        level(first, CacheSharing::Private),
        level(second, CacheSharing::Private),
        level(third, CacheSharing::AllVcpus),
    ]
}

/// Returns a platform with three vCPUs.
fn platform() -> Platform {
    let range = |start, size| BusRange { start, size };
    let device = |start, interrupt| InterruptingDevice {
        registers: range(start, 0x1000),
        interrupt,
    };
    Platform {
        vcpus: vec![0x8000_0000, 0x8000_0001, 0x8000_0100],
        caches: caches(),
        interrupt_controller: InterruptControllerAddresses {
            distributor: range(0x800_0000, 0x1_0000),
            redistributors: range(0x80a_0000, 0x6_0000),
            message_controller: MessageController::TranslationService(range(0x808_0000, 0x2_0000)),
        },
        pci: PciAddresses {
            configuration: range(0xe000_0000, 0x10_0000),
            bars: range(0xc000_0000, 0x2000_0000),
            large_bars: None,
        },
        serial_port: device(0x900_0000, 0),
        clock: range(0x901_0000, 0x1000),
        power_button: PowerButton {
            controller: device(0x903_0000, 1),
            line: 3,
        },
        panic_device: range(0x904_0000, 2),
        identity: IdentityAddresses {
            clock: range(0xfeb0_0000, 0x1000),
            generation: range(0xfeb0_1000, 16),
            interrupt: 2,
        },
    }
}

/// Returns a RAM range, with its address and size in MiB.
fn ram(start: u64, size: u32) -> RamRange {
    RamRange {
        start: GuestAddress::new(start << 20),
        size: ByteSize::from_mib(size),
    }
}

/// Returns the device tree for boot parameters without an initramfs.
fn tree(arguments: &str, initramfs: Option<RamRange>) -> Node {
    let hardware = Hardware::DeviceTree {
        platform: &platform(),
        memory: &[ram(4096, 512), ram(8192, 1024)],
    };
    let parameters = BootParameters {
        arguments,
        initramfs,
        random_seed: [7; 32],
    };
    decode(&encode(hardware, &parameters).unwrap())
}

/// Returns the value of a property. The path consists of the names of the nodes and the property.
fn value<'a>(root: &'a Node, path: &str) -> &'a [u8] {
    find(root, path).unwrap()
}

/// Returns the value of a property, if its node has it.
fn find<'a>(root: &'a Node, path: &str) -> Option<&'a [u8]> {
    let (nodes, property) = path.rsplit_once('/').unwrap_or(("", path));
    let node = nodes
        .split('/')
        .filter(|name| !name.is_empty())
        .fold(root, |node, name| {
            let mut children = node.children.iter();
            children.find(|child| child.name == name).unwrap()
        });
    let mut properties = node.properties.iter();
    let property = properties.find(|found| found.name == property);
    property.map(|property| property.value.as_slice())
}

/// Returns the 64-bit numbers of a property.
fn numbers(root: &Node, path: &str) -> Vec<u64> {
    let (numbers, rest) = value(root, path).as_chunks();
    assert_eq!(rest, []);
    numbers.iter().copied().map(u64::from_be_bytes).collect()
}

#[test]
fn the_tree_contains_the_boot_parameters() {
    let root = tree("console=ttyS0 quiet", Some(ram(4600, 3)));
    assert_eq!(value(&root, "chosen/bootargs"), b"console=ttyS0 quiet\0");
    assert_eq!(value(&root, "chosen/stdout-path"), b"/serial@9000000\0");
    assert_eq!(value(&root, "chosen/rng-seed"), [7; 32]);
    let start = numbers(&root, "chosen/linux,initrd-start");
    let end = numbers(&root, "chosen/linux,initrd-end");
    assert_eq!((start, end), (vec![4600 << 20], vec![4603 << 20]));
    let memory = numbers(&root, "memory@100000000/reg");
    assert_eq!(memory, [4096 << 20, 512 << 20, 8192 << 20, 1024 << 20]);

    let without = tree("", None);
    let chosen = &without.children[0];
    assert!(
        chosen
            .properties
            .iter()
            .all(|property| !property.name.contains("initrd"))
    );
}

#[test]
fn the_message_controller_can_be_a_frame() {
    let mut platform = platform();
    platform.interrupt_controller.message_controller = MessageController::Frame {
        registers: BusRange {
            start: 0x808_0000,
            size: 0x1_0000,
        },
        first_interrupt: 64,
        interrupt_count: 256,
    };
    let hardware = Hardware::DeviceTree {
        platform: &platform,
        memory: &[ram(4096, 512)],
    };
    let parameters = BootParameters {
        arguments: "",
        initramfs: None,
        random_seed: [7; 32],
    };
    let root = decode(&encode(hardware, &parameters).unwrap());
    let property = |name| {
        let path = format!("interrupt-controller@8000000/msi-controller@8080000/{name}");
        value(&root, &path).to_vec()
    };
    assert_eq!(property("compatible"), b"arm,gic-v2m-frame\0");
    assert_eq!(property("arm,msi-base-spi"), [0, 0, 0, 64]);
    assert_eq!(property("arm,msi-num-spis"), [0, 0, 1, 0]);
    assert_eq!(property("msi-controller"), []);
    // The PCI bus refers to the frame.
    let routes = &root
        .children
        .iter()
        .find(|node| node.name.starts_with("pci"));
    let routes = routes.unwrap().properties.iter();
    let route = routes
        .into_iter()
        .find(|property| property.name == "msi-map");
    assert_eq!(route.unwrap().value[4..8], property("phandle"));
}

#[test]
fn the_tree_of_a_machine_with_acpi_refers_to_efi() {
    let hardware = Hardware::Efi(EfiParameters {
        system_table: GuestAddress::new(0x1_0010_0000),
        memory_map: ram(4097, 1),
        descriptor_size: 40,
        descriptor_version: 1,
    });
    let parameters = BootParameters {
        arguments: "quiet",
        initramfs: None,
        random_seed: [7; 32],
    };
    let root = decode(&encode(hardware, &parameters).unwrap());
    // Linux ignores the ACPI tables if there is any other node.
    let names: Vec<_> = root.children.iter().map(|node| &node.name).collect();
    assert_eq!(names, ["chosen"]);
    assert_eq!(value(&root, "chosen/bootargs"), b"quiet\0");
    let table = numbers(&root, "chosen/linux,uefi-system-table");
    assert_eq!(table, [0x1_0010_0000]);
    let start = numbers(&root, "chosen/linux,uefi-mmap-start");
    let size = numbers(&root, "chosen/linux,uefi-mmap-size");
    assert_eq!((start, size), (vec![4097 << 20], vec![1 << 20]));
    let descriptor_size = value(&root, "chosen/linux,uefi-mmap-desc-size");
    assert_eq!(descriptor_size, [0, 0, 0, 40]);
    assert_eq!(
        value(&root, "chosen/linux,uefi-mmap-desc-ver"),
        [0, 0, 0, 1]
    );
    // The kernels of Debian and Ubuntu require this property.
    let secure_boot = value(&root, "chosen/linux,uefi-secure-boot");
    assert_eq!(secure_boot, [0, 0, 0, 2]);
}

#[test]
fn the_pci_bus_has_a_window_above_the_ram_if_there_is_one() {
    let mut platform = platform();
    let ranges = |platform: &Platform| {
        let hardware = Hardware::DeviceTree {
            platform,
            memory: &[ram(4096, 512)],
        };
        let parameters = BootParameters {
            arguments: "",
            initramfs: None,
            random_seed: [7; 32],
        };
        let root = decode(&encode(hardware, &parameters).unwrap());
        let (windows, rest) = value(&root, "pcie@e0000000/ranges").as_chunks::<28>();
        assert_eq!(rest, []);
        windows.to_vec()
    };
    assert_eq!(ranges(&platform).len(), 1);
    platform.pci.large_bars = Some(BusRange {
        start: 1 << 39,
        size: 1 << 39,
    });
    let [low, high] = ranges(&platform)[..] else {
        panic!("there are not two windows");
    };
    assert_eq!(low[..12], [2, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0]);
    // 64-bit memory, the address on the bus, the address in the guest, and the size.
    let address = (1_u64 << 39).to_be_bytes();
    assert_eq!(high[..4], [3, 0, 0, 0]);
    assert_eq!(high[4..], [address; 3].concat());
}

#[test]
fn a_vcpu_has_its_affinity_as_its_address() {
    let root = tree("", None);
    let vcpus = root.children.iter().find(|node| node.name == "cpus");
    let names: Vec<_> = vcpus
        .unwrap()
        .children
        .iter()
        .map(|node| &node.name)
        .collect();
    assert_eq!(names, ["cpu@0", "cpu@1", "cpu@100", "l3-cache"]);
    assert_eq!(numbers(&root, "cpus/cpu@100/reg"), [0x100]);
}

#[test]
fn a_vcpu_refers_to_its_own_and_to_the_shared_cache() {
    let root = tree("", None);
    let cell = |path: &str| u32::from_be_bytes(value(&root, path).try_into().unwrap());
    assert_eq!(cell("cpus/cpu@1/d-cache-size"), 64 << 10);
    assert_eq!(cell("cpus/cpu@1/i-cache-sets"), 128);
    assert_eq!(find(&root, "cpus/cpu@1/l2-cache/cache-sets"), None);
    let own = ["cpu@0", "cpu@1", "cpu@100"].map(|vcpu| {
        let own = cell(&format!("cpus/{vcpu}/l2-cache/phandle"));
        assert_eq!(cell(&format!("cpus/{vcpu}/next-level-cache")), own);
        let next = cell(&format!("cpus/{vcpu}/l2-cache/next-level-cache"));
        assert_eq!(next, cell("cpus/l3-cache/phandle"));
        own
    });
    assert!(own[0] != own[1] && own[1] != own[2]);
    assert_eq!(cell("cpus/l3-cache/cache-level"), 3);
    assert_eq!(cell("cpus/l3-cache/cache-size"), 8 << 20);
    assert_eq!(value(&root, "cpus/l3-cache/cache-unified"), []);
}

#[test]
fn only_the_interrupts_of_timers_are_level_triggered() {
    let root = tree("", None);
    let cells = |path: &str| -> Vec<u32> {
        let (cells, _) = value(&root, path).as_chunks();
        cells.iter().copied().map(u32::from_be_bytes).collect()
    };
    // The kind (0 is shared, 1 is private), the number, and the trigger (1 is a rising edge, 4 is a
    // high level).
    assert_eq!(cells("serial@9000000/interrupts"), [0, 0, 1]);
    assert_eq!(cells("gpio@9030000/interrupts"), [0, 1, 1]);
    let timers = [[1, 13, 4], [1, 14, 4], [1, 11, 4], [1, 10, 4]];
    assert_eq!(cells("timer/interrupts"), timers.concat());
}

#[test]
fn the_power_button_is_a_key() {
    let root = tree("", None);
    let cells = |path: &str| value(&root, path).as_chunks().0.to_vec();
    // `KEY_POWER` of Linux.
    assert_eq!(cells("gpio-keys/power/linux,code"), [[0, 0, 0, 116]]);
    // Line 3 of the controller, which is high while the button is pressed.
    let controller = cells("gpio@9030000/phandle")[0];
    let line = [controller, [0, 0, 0, 3], [0; 4]];
    assert_eq!(cells("gpio-keys/power/gpios"), line);
}

#[test]
fn messages_of_all_pci_functions_reach_the_controller() {
    let root = tree("", None);
    let controller = "interrupt-controller@8000000/msi-controller@8080000/phandle";
    // The first requester ID, the controller, the first device ID, and the number of IDs.
    let map = [&[0; 4], value(&root, controller), &[0; 4], &[0, 1, 0, 0]].concat();
    assert_eq!(value(&root, "pcie@e0000000/msi-map"), map);
}

/// Adds the number of each node to `defined`, and each reference to another node to `used`.
fn collect_references(node: &Node, defined: &mut Vec<u32>, used: &mut Vec<u32>) {
    for Property { name, value } in &node.properties {
        let (cells, _) = value.as_chunks();
        let cell = |index: usize| u32::from_be_bytes(cells[index]);
        match name.as_str() {
            "phandle" => defined.push(cell(0)),
            "interrupt-parent" | "clocks" | "gpios" | "next-level-cache" => used.push(cell(0)),
            "msi-map" => used.push(cell(1)),
            _ => {}
        }
    }
    for child in &node.children {
        collect_references(child, defined, used);
    }
}

#[test]
fn every_reference_has_a_target() {
    let (mut defined, mut used) = (Vec::new(), Vec::new());
    collect_references(&tree("", None), &mut defined, &mut used);
    defined.sort_unstable();
    used.sort_unstable();
    used.dedup();
    assert_eq!(defined, used);
}

#[test]
fn a_tree_above_the_limit_of_linux_is_rejected() {
    let arguments = "a".repeat(2 << 20);
    let hardware = Hardware::DeviceTree {
        platform: &platform(),
        memory: &[],
    };
    let parameters = BootParameters {
        arguments: &arguments,
        initramfs: None,
        random_seed: [0; 32],
    };
    let error = encode(hardware, &parameters).unwrap_err();
    assert!(matches!(error, DeviceTreeError::TooLarge { .. }));
}
