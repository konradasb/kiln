//! Boots a kernel for aarch64 with two vCPUs.

use std::fs::File;

use kiln_boot::{BootSources, plan};
use kiln_bus::BusRange;
use kiln_device_tree::{
    Hardware, IdentityAddresses, InterruptControllerAddresses, InterruptingDevice,
    MessageController, PciAddresses, Platform, PowerButton,
};
use kiln_hypervisor::{GicAddresses, Hypervisor, RegisterId, Vcpu, VcpuStart, Vm};
use kiln_kvm::Kvm;
use kiln_lab_files::lab_kernel;
use kiln_memory::{Backing, GuestMemory, RamRange, aarch64_layout};
use kiln_units::{ByteSize, GuestAddress};

use crate::{check_output, initramfs, run_until_reset};

/// The address of the interrupt controller.
const GIC: GicAddresses = GicAddresses {
    distributor: GuestAddress::new(0x800_0000),
    redistributors: GuestAddress::new(0x80a_0000),
    message_controller: GuestAddress::new(0x808_0000),
};

/// The registers of the serial port.
const SERIAL_PORT: BusRange = BusRange {
    start: 0x900_0000,
    size: 8,
};

/// The pages of the VM identity.
const IDENTITY: RamRange = RamRange {
    start: GuestAddress::new(0xfeb0_0000),
    size: ByteSize::from_kib(8),
};

/// Returns the description of the machine. Only the interrupt controller, the serial port and the
/// identity exist. Linux finds no device at the other addresses.
fn platform(vcpus: &[Box<dyn Vcpu>]) -> Platform {
    let range = |start, size| BusRange { start, size };
    let affinities = vcpus
        .iter()
        .map(|vcpu| vcpu.register(RegisterId::AFFINITY).unwrap());
    let vcpu_count = u64::try_from(vcpus.len()).unwrap();
    let redistributor = GicAddresses::REDISTRIBUTOR_SIZE.as_u64();
    let sized = |address: GuestAddress, size: ByteSize| range(address.as_u64(), size.as_u64());
    let identity = IDENTITY.start.as_u64();
    Platform {
        vcpus: affinities.collect(),
        caches: Vec::new(),
        interrupt_controller: InterruptControllerAddresses {
            distributor: sized(GIC.distributor, GicAddresses::DISTRIBUTOR_SIZE),
            redistributors: range(GIC.redistributors.as_u64(), redistributor * vcpu_count),
            message_controller: MessageController::TranslationService(sized(
                GIC.message_controller,
                kiln_hypervisor::MessageController::TranslationService.size(),
            )),
        },
        pci: PciAddresses {
            configuration: range(0xe000_0000, 1 << 20),
            bars: range(0xc000_0000, 0x2000_0000),
            large_bars: None,
        },
        serial_port: InterruptingDevice {
            registers: SERIAL_PORT,
            interrupt: 0,
        },
        clock: range(0x901_0000, 0x1000),
        power_button: PowerButton {
            controller: InterruptingDevice {
                registers: range(0x903_0000, 0x1000),
                interrupt: 1,
            },
            line: 3,
        },
        panic_device: range(0x904_0000, 2),
        identity: IdentityAddresses {
            clock: range(identity, 0x1000),
            generation: range(identity + 0x1000, 16),
            interrupt: 2,
        },
    }
}

/// Creates two vCPUs, and starts the interrupt controller.
fn create_vcpus(vm: &dyn Vm) -> Vec<Box<dyn Vcpu>> {
    let starts = [VcpuStart::Running, VcpuStart::PoweredOff];
    let vcpus = (0..).zip(starts).map(|(index, start)| {
        let vcpu = vm.create_vcpu(index).unwrap();
        vcpu.initialise(start).unwrap();
        vcpu
    });
    let vcpus = vcpus.collect();
    vm.start_interrupt_controller(&GIC).unwrap();
    vcpus
}

#[test]
#[ignore = "needs a lab host"]
fn an_image_boots_with_a_device_tree() {
    let memory = GuestMemory::new(&aarch64_layout(ByteSize::from_mib(256)), Backing::Memfd);
    let memory = memory.unwrap();
    let (kernel, initramfs) = (File::open(lab_kernel()).unwrap(), initramfs());
    let sources = BootSources {
        kernel: &kernel,
        initramfs: Some(&initramfs),
        arguments: "console=ttyS0 earlycon panic=-1 kiln.test=1",
    };
    let vm = Kvm::open().unwrap().create_vm().unwrap();
    vm.add_memory(&memory).unwrap();
    let identity = GuestMemory::new(&[IDENTITY], Backing::Private).unwrap();
    vm.add_read_only_memory(&identity).unwrap();
    let vcpus = create_vcpus(&*vm);

    let plan = plan(&memory, &sources).unwrap();
    plan.entry().apply(&*vcpus[0]).unwrap();
    let ram: Vec<_> = memory.boot_ranges().collect();
    let hardware = Hardware::DeviceTree {
        platform: &platform(&vcpus),
        memory: &ram,
    };
    let guest = plan.write(&memory, hardware, [7; 32]).unwrap();
    guest.images.load(&memory).unwrap();
    let output = run_until_reset(vcpus, SERIAL_PORT.start);

    let expected = [
        "kiln.test=1",
        "[mem 0x0000000100000000-0x000000010fffffff]",
        "psci: PSCIv1.",
        "SMP: Total of 2 processors activated",
        "ITS@0x0000000008080000",
        "pci-host-generic e0000000.pcie",
        // The error code means "exec format error", so the kernel has read the file.
        "Failed to execute /init (error -8)",
    ];
    // Messages about an invalid description of the machine.
    let unexpected = [
        "OF: fdt:",
        "OF: Bad",
        "mismatch",
        "WARNING:",
        "Firmware Bug",
    ];
    check_output(&output, &expected, &unexpected);
}
