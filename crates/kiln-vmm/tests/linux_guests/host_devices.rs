//! Guests with a PCI device of the host.
//!
//! The tests use the first device that is bound to `vfio-pci`, and pass without a check if the host
//! has none. They need no driver for the device in the guest.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_lab_files::{HostDevice, host_device};
use kiln_spec::{HostDeviceSpec, OnReboot, SerialOutput, VmSpec, VsockSpec};
use kiln_units::{ByteSize, PciAddress};
use kiln_vfio_files::HostDeviceFiles;
use kiln_vmm::{Action, DeviceKind, NewSizes, Vm, VmState};

use crate::confined_vm::{ConfinedVm, PATIENCE};
use crate::machine::spec_with_root;
use crate::snapshots::Directory;
use crate::vsock::ask;

/// Returns the first device that is bound to `vfio-pci`. No other test uses it until the second
/// value is dropped.
pub(crate) fn free_device() -> Option<(PciAddress, HostDevice)> {
    let device = host_device();
    if device.is_none() {
        eprintln!("skipped: no PCI device of this host is bound to vfio-pci");
    }
    let device = device?;
    Some((device.address.parse().unwrap(), device))
}

/// Returns a guest with the device that runs commands, and the socket for the commands.
fn spec(files: &Directory, address: PciAddress) -> (VmSpec, PathBuf) {
    let socket = files.0.join("vsock");
    let mut spec = spec_with_root();
    spec.memory.size = ByteSize::from_mib(256);
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..VsockSpec::default()
    });
    spec.host_devices.push(HostDeviceSpec { id: None, address });
    (spec, socket)
}

/// Returns the identity of the device on the host, in the form of [`IDENTITIES`].
fn identity(address: PciAddress) -> String {
    let read = |name| fs::read_to_string(format!("/sys/bus/pci/devices/{address}/{name}")).unwrap();
    format!("{} {}", read("vendor").trim(), read("device").trim())
}

/// Enables all PCI devices, and prints their identities. Enabling a device fails if one of its BARs
/// has no address.
const IDENTITIES: &str = "for d in /sys/bus/pci/devices/*; do \
                          echo 1 > $d/enable; echo $(cat $d/vendor) $(cat $d/device); done";

/// Starts a VM whose control thread has the seccomp filter of a real process.
fn start(spec: VmSpec) -> ConfinedVm {
    let kind = if spec.lifecycle.hotplug {
        ThreadKind::HotplugControl
    } else {
        ThreadKind::Control
    };
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    ConfinedVm::new(vm, kind)
}

/// Waits until a condition is true for the VM.
#[track_caller]
fn wait_until(vm: &ConfinedVm, condition: fn(&mut Vm) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    while !vm.call(condition) {
        assert_eq!(vm.call(|vm| vm.state()), VmState::Running);
        assert!(Instant::now() < deadline, "the guest does not react");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_has_a_device_of_the_host_also_after_a_reboot() {
    let Some((address, _guard)) = free_device() else {
        return;
    };
    let files = Directory::new("host-device");
    let (mut spec, socket) = spec(&files, address);
    spec.lifecycle.on_reboot = OnReboot::Restart;
    let vm = start(spec);
    let expected = identity(address);
    let found = ask(&socket, IDENTITIES);
    assert!(found.contains(&expected), "{found}");
    ask(&socket, "busybox reboot -f");
    wait_until(&vm, |vm| vm.reboot_count() == 1);
    let found = ask(&socket, IDENTITIES);
    assert!(found.contains(&expected), "{found}");
}

#[test]
#[ignore = "needs a lab host"]
fn bars_with_64_bits_are_above_the_ram() {
    /// Prints the start and the flags of the BARs of all devices, after the kernel has enabled
    /// them.
    const BARS: &str = "for d in /sys/bus/pci/devices/*; do echo 1 2> /dev/null > $d/enable; \
                        [ $(cat $d/vendor) = 0x1af4 ] || head -n 6 $d/resource; done";
    /// The flag of a memory BAR with 64 bits in Linux (`IORESOURCE_MEM_64`).
    const HAS_64_BITS: u64 = 0x10_0000;
    let Some((address, _guard)) = free_device() else {
        return;
    };
    let files = Directory::new("host-device-bars");
    let (spec, socket) = spec(&files, address);
    let _vm = start(spec);
    let bars = ask(&socket, BARS);
    let number = |text: &str| {
        let digits = text.strip_prefix("0x");
        let number = digits.and_then(|digits| u64::from_str_radix(digits, 16).ok());
        number.unwrap_or_else(|| panic!("{bars}"))
    };
    let mut found = 0;
    for line in bars.lines().filter(|line| line.starts_with("0x")) {
        let fields: Vec<_> = line.split_whitespace().map(number).collect();
        let [start, _, flags] = fields[..] else {
            panic!("{bars}");
        };
        if start != 0 {
            assert_eq!(start >= 1 << 32, flags & HAS_64_BITS != 0, "{bars}");
            found += 1;
        }
    }
    assert!(found > 0, "{bars}");
}

#[test]
#[ignore = "needs a lab host"]
#[cfg(target_arch = "x86_64")]
fn the_pin_of_a_device_has_a_level_triggered_line() {
    /// Prints the interrupt controller, the line and the mode of the pin of the first PCI device of
    /// the host, after the kernel has enabled the device.
    const PIN: &str = "for d in /sys/bus/pci/devices/*; do \
                       [ $(cat $d/vendor) = 0x1af4 ] && continue; \
                       [ $(cat $d/class) = 0x060000 ] && continue; \
                       echo 1 > $d/enable; cd /sys/kernel/irq/$(cat $d/irq); \
                       echo $(cat chip_name) $(cat hwirq) $(cat type); break; done";
    /// The offset of the interrupt pin in the configuration space.
    const INTERRUPT_PIN: usize = 0x3d;
    let Some((address, _guard)) = free_device() else {
        return;
    };
    let configuration = fs::read(format!("/sys/bus/pci/devices/{address}/config")).unwrap();
    if configuration[INTERRUPT_PIN] == 0 {
        eprintln!("skipped: {address} has no interrupt pin");
        return;
    }
    let files = Directory::new("host-device-pin");
    let (spec, socket) = spec(&files, address);
    let _vm = start(spec);
    let pin = ask(&socket, PIN);
    let mut words = pin.split_whitespace();
    assert_eq!(words.next(), Some("IO-APIC"), "{pin}");
    let line: u32 = words.next().unwrap().parse().unwrap();
    assert!((16..24).contains(&line), "{pin}");
    assert_eq!(words.next(), Some("level"), "{pin}");
}

#[test]
#[ignore = "needs a lab host"]
fn memory_can_be_added_to_a_guest_with_a_device() {
    let Some((address, _guard)) = free_device() else {
        return;
    };
    let files = Directory::new("host-device-memory");
    let (mut spec, socket) = spec(&files, address);
    spec.memory.max = Some(ByteSize::from_mib(512));
    let vm = start(spec);
    ask(&socket, "true");
    vm.call(|vm| {
        vm.resize(NewSizes {
            memory: Some(ByteSize::from_mib(512)),
            ..NewSizes::default()
        })
    })
    .unwrap();
    wait_until(&vm, |vm| {
        vm.take_resized_memory() == Some(ByteSize::from_mib(512))
    });
    let found = ask(&socket, IDENTITIES);
    assert!(found.contains(&identity(address)), "{found}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_with_a_device_of_the_host_cannot_be_saved() {
    let Some((address, _guard)) = free_device() else {
        return;
    };
    let files = Directory::new("host-device-state");
    let (spec, socket) = spec(&files, address);
    let vm = start(spec);
    ask(&socket, "true");
    let directory = Directory::new("host-device-refused");
    let save_files = directory.files();
    let refused = vm.call(move |vm| vm.save(save_files)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::HiddenByBackEnd);
}

/// Opens the files of the device, as a client does.
fn files(address: PciAddress) -> HostDeviceFiles {
    HostDeviceFiles::open(&[address]).unwrap().remove(0)
}

/// Returns the number of PCI devices of the guest with an identity.
fn count(socket: &Path, identity: &str) -> usize {
    let identities = ask(socket, IDENTITIES);
    identities.lines().filter(|line| *line == identity).count()
}

/// Waits until the guest has this number of devices with an identity.
#[track_caller]
fn wait_for_count(socket: &Path, identity: &str, expected: usize) {
    let deadline = Instant::now() + PATIENCE;
    while count(socket, identity) != expected {
        assert!(Instant::now() < deadline, "{}", ask(socket, IDENTITIES));
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_device_of_the_host_can_be_added_and_removed() {
    let Some((address, _guard)) = free_device() else {
        return;
    };
    let identity = identity(address);
    let directory = Directory::new("added-host-device");
    let (mut spec, socket) = spec(&directory, address);
    let device = spec.host_devices.remove(0);
    spec.lifecycle.hotplug = true;
    let vm = start(spec);
    assert_eq!(count(&socket, &identity), 0);
    // The device can be added again after its removal, because the host has it back.
    for _ in 0..3 {
        let (new, files) = (device.clone(), files(address));
        vm.call(move |vm| vm.add_host_device(new, files)).unwrap();
        wait_for_count(&socket, &identity, 1);
        let id = vm.call(|vm| vm.spec().host_devices[0].id.clone()).unwrap();
        assert_eq!(id, "host0");
        vm.call(|vm| vm.request_removal(DeviceKind::Host, "host0"))
            .unwrap();
        wait_until(&vm, |vm| vm.spec().host_devices.is_empty());
        assert_eq!(count(&socket, &identity), 0);
    }
    let changes = vm.call(Vm::take_device_changes);
    assert_eq!(changes.len(), 6);
    assert_eq!(changes[5].kind, DeviceKind::Host);
}
