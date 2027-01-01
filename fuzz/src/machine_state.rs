//! The restore of a machine from an untrusted state.
//!
//! This is the only target that requires KVM. Only a complete machine executes the code behind the
//! checks of the state: the vCPUs, the interrupts, and devices that resume requests in flight. On a
//! host without KVM, the target prints a message and does nothing.

use std::collections::VecDeque;
use std::fs;
use std::sync::{LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use arbitrary::Arbitrary;
use kiln_hypervisor::HypervisorError;
use kiln_memory::GuestMemory;
#[cfg(target_arch = "aarch64")]
use kiln_memory::aarch64_layout as boot_layout;
#[cfg(target_arch = "x86_64")]
use kiln_memory::x86_64_layout as boot_layout;
use kiln_spec::{DiskSpec, SavedClock, SerialOutput, VmSpec, VsockSpec};
use kiln_test_files::TestDirectory;
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::{Buffer, Driver};
use kiln_vmm::{
    MachineError, MachineState, MemoryLayout, PausedMachine, RestingMachine, RestoredDisks,
};
use rustix::io::Errno;
use serde_json::{Value, json};

use crate::kernel::kernel_with_code;
use crate::state_edit::Edit;

/// The memory size at boot.
const MEMORY: ByteSize = ByteSize::from_mib(8);

/// The requested memory size. The guest has plugged two blocks of it, and has not requested more
/// yet.
const GROWN_MEMORY: ByteSize = ByteSize::from_mib(16);

/// The offset of the device queues in RAM, in order.
const QUEUES: ByteSize = ByteSize::from_mib(4);

/// The space for each queue, including its buffer.
const QUEUE_SPACING: u64 = 0x4000;

/// The number of entries of each queue.
const QUEUE_SIZE: u16 = 8;

/// The guest code: it writes characters to the serial port in an infinite loop.
#[cfg(target_arch = "aarch64")]
const CODE: &[u8] = &[
    0x00, 0x20, 0xa1, 0xd2, // mov x0, 0x9000000
    0x61, 0x0d, 0x80, 0x52, // mov w1, 'k'
    0x01, 0x00, 0x00, 0x39, // strb w1, [x0]
    0xff, 0xff, 0xff, 0x17, // b to the instruction before
];

/// The guest code: it writes characters to the serial port in an infinite loop.
#[cfg(target_arch = "x86_64")]
const CODE: &[u8] = &[
    0xba, 0xf8, 0x03, 0x00, 0x00, // mov edx, 0x3f8
    0xb0, 0x6b, // mov al, 'k'
    0xee, // out dx, al
    0xeb, 0xfd, // jmp to the instruction before
];

/// The configuration spaces of the two disks.
const DISK_REGISTERS: [&str; 2] = [
    "/board/virtio/0/transport/device_registers",
    "/board/virtio/1/transport/device_registers",
];

/// The number of hexadecimal digits of the disk registers that every driver can read. The registers
/// after them belong to optional features. After a restore, they describe the actual disk. If the
/// driver uses one of the features, Kiln refuses a state in which they differ.
const COMMON_DISK_REGISTERS: usize = 2 * 36;

/// The configuration space of the vsock device, which follows the two disks. It contains the guest
/// CID. After a restore, that is the CID in the spec and not the one in the state.
const VSOCK_REGISTERS: &str = "/board/virtio/2/transport/device_registers";

/// The power button of an aarch64 machine with a device tree. This machine has ACPI tables instead,
/// so Kiln ignores the registers in the state, and saves their initial values.
const POWER_BUTTON: &str = "/board/power_button";

/// The index register of the RTC of an x86-64 machine.
const CLOCK_INDEX: &str = "/board/clock/index";

/// The bits of the index register of the RTC. A restore clears the highest bit, like a write of the
/// guest.
const CLOCK_INDEX_BITS: u64 = 0x7f;

/// The configuration space of the memory device, which is the last device. It describes the actual
/// memory, and not the one in the state.
const MEMORY_REGISTERS: &str = "/board/virtio/4/transport/device_registers";

/// The interrupt controller of aarch64, which KVM emulates. KVM corrects invalid values.
const INTERRUPT_CONTROLLER: &str = "/board/interrupt_controller";

/// The run time of the guest, which is sufficient for the devices to complete all requests.
const RUN_TIME: Duration = Duration::from_millis(1);

/// The modifications of the state, and the options of the restore.
#[derive(Arbitrary, Debug)]
struct Input {
    /// The modifications.
    edits: Vec<Edit>,
    /// Whether the guest clock excludes the time since the snapshot.
    is_same_time: bool,
}

/// A saved machine with requests in all devices.
struct Saved {
    /// The spec. The files at its paths no longer exist.
    spec: Value,
    /// The remaining state.
    state: Value,
    /// The guest memory, without pages of zeros.
    pages: Vec<(GuestAddress, Vec<u8>)>,
}

/// The initial machine of all inputs, or `None` on a host without KVM.
static SAVED: LazyLock<Option<Saved>> = LazyLock::new(|| {
    if fs::File::open("/dev/kvm").is_err() {
        eprintln!("KVM is not available to this user: the target does nothing");
        return None;
    }
    Some(Saved::new())
});

/// Restores a machine from a modified state. Kiln can refuse the state. Otherwise the guest runs,
/// and the machine can be saved and restored again.
pub fn machine_state(data: &[u8]) {
    let (Some(input), Some(saved)) = (crate::input::<Input>(data), &*SAVED) else {
        return;
    };
    // Each run takes as long as a restore, so an unmodified state is skipped.
    if !input.edits.is_empty() {
        // A refusal is a valid result.
        let _ = restore(saved, &input);
    }
}

/// Restores a machine from a modified state and runs its guest, or returns the error.
fn restore(saved: &Saved, input: &Input) -> Result<(), String> {
    let mut state = saved.state.clone();
    for edit in &input.edits {
        edit.make(&mut state);
    }
    // This target alone chooses the files that a machine opens, because it runs without
    // confinement.
    state["spec"] = saved.spec.clone();
    let state = serde_json::from_value::<MachineState>(state);
    let state = state.map_err(|error| error.to_string())?;
    let clock = if input.is_same_time {
        SavedClock::Continue
    } else {
        SavedClock::CatchUp
    };
    let mut expected = serde_json::to_value(&state).unwrap();
    for ignored in [VSOCK_REGISTERS, POWER_BUTTON] {
        if let Some(value) = expected.pointer_mut(ignored) {
            *value = saved.state.pointer(ignored).unwrap().clone();
        }
    }
    if let Some(index) = expected.pointer_mut(CLOCK_INDEX) {
        *index = (index.as_u64().unwrap() & CLOCK_INDEX_BITS).into();
    }
    for registers in DISK_REGISTERS {
        let actual = saved.state.pointer(registers).and_then(Value::as_str);
        let modified = expected.pointer(registers).and_then(Value::as_str);
        let (_, optional) = actual.unwrap().split_at(COMMON_DISK_REGISTERS);
        // Kiln refuses a state with registers of another length.
        if let Some(common) = modified.and_then(|text| text.get(..COMMON_DISK_REGISTERS)) {
            let restored = format!("{common}{optional}");
            *expected.pointer_mut(registers).unwrap() = restored.into();
        }
    }
    let memory = saved.memory(&state)?;
    let machine = OwnedMachine::restore(state, memory, clock);
    let machine = machine.map_err(|error| error.to_string())?;
    let restored = serde_json::to_value(machine.machine.state().unwrap()).unwrap();
    for part in [MEMORY_REGISTERS, INTERRUPT_CONTROLLER] {
        if let Some(value) = expected.pointer_mut(part) {
            *value = restored.pointer(part).unwrap().clone();
        }
    }
    machine.check_state(&expected);
    let machine = machine.saved_again();
    // The host detects unsupported clocks only at this point.
    let OwnedMachine { machine, files } = machine;
    let running = machine.wake().resume();
    let running = running.map_err(|error| error.to_string())?;
    // The guest can also power off or reset the machine.
    let _ = running.events().wait(RUN_TIME);
    let machine = running.pause().unwrap().rest().unwrap();
    if !is_ended(&machine) {
        take_down(OwnedMachine { machine, files }.saved_again());
    }
    Ok(())
}

/// Returns whether KVM has ended the VM. It does so if a vCPU cannot enter system management mode,
/// for example because its state does not fit into RAM. The state of the VM is no longer available
/// then.
fn is_ended(machine: &RestingMachine) -> bool {
    let Err(MachineError::Hypervisor(HypervisorError::Refused { source, .. })) = machine.state()
    else {
        return false;
    };
    source.raw_os_error() == Some(Errno::IO.raw_os_error())
}

/// A machine and its files.
struct OwnedMachine {
    /// The machine.
    machine: RestingMachine,
    /// The files.
    files: TestDirectory,
}

impl OwnedMachine {
    /// Restores a machine with its own files.
    fn restore(
        mut state: MachineState,
        memory: GuestMemory,
        clock: SavedClock,
    ) -> Result<Self, MachineError> {
        let files = TestDirectory::new("fuzz");
        set_paths(&mut state.spec, &files);
        let machine =
            RestingMachine::restore(state, memory, RestoredDisks::default(), clock, None)?;
        Ok(Self { machine, files })
    }

    /// Saves and restores the machine, which must succeed regardless of the actions of the guest.
    fn saved_again(self) -> Self {
        let state = serde_json::to_value(self.machine.state().unwrap()).unwrap();
        let copy = serde_json::from_value(state.clone()).unwrap();
        let memory = self.machine.memory().clone();
        // The machine no longer uses the memory.
        take_down(self);
        let copy = Self::restore(copy, memory, SavedClock::CatchUp);
        // The guest runs for a time that varies, so the input alone may not repeat the failure.
        let copy = copy.map_err(|error| format!("{error:?}: {}", state["vcpus"]));
        let copy = copy.unwrap();
        copy.check_state(&state);
        copy
    }

    /// Checks the devices and the clocks. The state of the vCPUs is not compared, because KVM
    /// corrects invalid values.
    fn check_state(&self, expected: &Value) {
        let state = serde_json::to_value(self.machine.state().unwrap()).unwrap();
        for part in ["board", "clocks"] {
            assert_same(part, &state[part], &expected[part]);
        }
    }
}

/// Compares two values, and prints the first difference instead of both complete states.
fn assert_same(place: &str, found: &Value, expected: &Value) {
    match (found, expected) {
        (Value::Object(found), Value::Object(expected)) if found.len() == expected.len() => {
            for (name, value) in found {
                assert_same(&format!("{place}.{name}"), value, &expected[name]);
            }
        }
        (Value::Array(found), Value::Array(expected)) if found.len() == expected.len() => {
            for (index, pair) in found.iter().zip(expected).enumerate() {
                assert_same(&format!("{place}[{index}]"), pair.0, pair.1);
            }
        }
        _ => assert_eq!(found, expected, "{place}"),
    }
}

/// Drops a machine. The kernel takes 40 ms for this, most of it idle. Another thread therefore
/// drops the machine, with a limit on the number of concurrent drops. The files are removed first,
/// because a test can end before this thread.
fn take_down(machine: OwnedMachine) {
    const MOST: usize = 16;
    static LEAVING: Mutex<VecDeque<JoinHandle<()>>> = Mutex::new(VecDeque::new());
    let OwnedMachine { machine, files } = machine;
    drop(files);
    let mut leaving = LEAVING.lock().unwrap();
    if leaving.len() == MOST {
        leaving.pop_front().unwrap().join().unwrap();
    }
    leaving.push_back(thread::spawn(move || drop(machine)));
}

/// Sets the paths in the spec of a machine, and creates the files.
fn set_paths(spec: &mut VmSpec, directory: &TestDirectory) {
    let kernel = directory.join("kernel");
    fs::write(&kernel, kernel_with_code(CODE)).unwrap();
    spec.boot.kernel = Some(kernel);
    for (index, disk) in spec.disks.iter_mut().enumerate() {
        disk.path = directory.join(format!("disk-{index}"));
        fs::write(&disk.path, vec![0xd1; 0x1_0000]).unwrap();
    }
    if let Some(vsock) = &mut spec.vsock {
        vsock.socket = Some(directory.join("socket"));
    }
}

impl Saved {
    /// Creates and saves a machine with one device of each type that requires no privileges.
    fn new() -> Self {
        let disk = |read_only| DiskSpec {
            read_only,
            ..DiskSpec::new("/disk")
        };
        let mut spec = VmSpec {
            disks: vec![disk(true), disk(false)],
            vsock: Some(VsockSpec::default()),
            ..Default::default()
        };
        spec.memory.size = MEMORY;
        spec.memory.max = Some(ByteSize::from_mib(64));
        (spec.cpu.count, spec.cpu.max) = (2, Some(3));
        spec.serial.output = SerialOutput::None;
        spec.name_devices();
        let directory = TestDirectory::new("fuzz");
        set_paths(&mut spec, &directory);
        let machine = PausedMachine::new(spec, None).unwrap().rest().unwrap();
        let mut state = serde_json::to_value(machine.state().unwrap()).unwrap();
        for (number, device) in (0..).zip(state["board"]["virtio"].as_array_mut().unwrap()) {
            set_up(device, number, machine.memory());
        }
        state["memory"]["blocks"] = json!([{ "first": 0, "count": 1 }, { "first": 3, "count": 1 }]);
        let mut spec = state.as_object_mut().unwrap().remove("spec").unwrap();
        spec["memory"]["size"] = GROWN_MEMORY.to_string().into();
        Self {
            spec,
            state,
            pages: used_pages(machine.memory()),
        }
    }

    /// Returns guest memory with the content of the saved machine, or an error if the state
    /// describes invalid memory.
    fn memory(&self, state: &MachineState) -> Result<GuestMemory, String> {
        let layout = MemoryLayout::of_state(state).map_err(|error| error.to_string())?;
        let memory = layout.allocate().map_err(|error| error.to_string())?;
        for (address, page) in &self.pages {
            let written = memory.write_bytes(*address, page);
            written.map_err(|error| error.to_string())?;
        }
        Ok(memory)
    }
}

/// Modifies the state of a device as if a driver had initialised it. Each queue has one available
/// chain that the device has not processed.
fn set_up(device: &mut Value, number: u64, memory: &GuestMemory) {
    /// The maximum number of queues of a device.
    const MAX_QUEUES: u64 = 8;
    /// The device status after a complete initialisation.
    const READY: u8 = 15;
    /// `VIRTIO_F_VERSION_1`, the only feature that every driver accepts.
    const VERSION_1: u64 = 1 << 32;
    let ram = boot_layout(MEMORY)[0].start;
    let queues = ram.checked_add(QUEUES).unwrap().as_u64();
    let registers = &mut device["transport"]["front_end"]["registers"];
    registers["status"] = READY.into();
    registers["features"] = VERSION_1.into();
    for (index, queue) in (0..).zip(registers["queues"].as_array_mut().unwrap()) {
        let start = queues + (number * MAX_QUEUES + index) * QUEUE_SPACING;
        let buffer = |offset| Buffer {
            address: GuestAddress::new(start + 0x1000 + offset),
            size: ByteSize::from_bytes(0x200),
        };
        let mut driver = Driver::new(memory, GuestAddress::new(start), QUEUE_SIZE);
        driver.add(&[buffer(0)], &[buffer(0x200)]).unwrap();
        queue["layout"] = serde_json::to_value(driver.queue_state(false).layout).unwrap();
        queue["is_enabled"] = true.into();
    }
}

/// Returns the pages that are not all zeros.
fn used_pages(memory: &GuestMemory) -> Vec<(GuestAddress, Vec<u8>)> {
    const PAGE: usize = 4096;
    let mut pages = Vec::new();
    for range in memory.usable_ranges() {
        for offset in (0..range.size.as_usize()).step_by(PAGE) {
            let address = range.start.checked_add(ByteSize::from_usize(offset));
            let mut page = vec![0; PAGE];
            memory.read_bytes(address.unwrap(), &mut page).unwrap();
            if page.iter().any(|byte| *byte != 0) {
                pages.push((address.unwrap(), page));
            }
        }
    }
    pages
}

#[cfg(test)]
mod tests {

    use super::*;

    /// Detects a target that refuses every state.
    #[test]
    #[ignore = "needs a lab host"]
    fn a_state_without_changes_is_accepted_and_runs() {
        let saved = SAVED.as_ref().unwrap();
        for is_same_time in [false, true] {
            let input = Input {
                edits: Vec::new(),
                is_same_time,
            };
            restore(saved, &input).unwrap();
        }
    }

    /// The test of all regressions skips this target, because it runs on machines without KVM.
    #[test]
    #[ignore = "needs a lab host"]
    fn registers_of_an_unused_disk_feature_describe_the_actual_disk() {
        machine_state(include_bytes!(
            "../regressions/machine_state/registers-of-an-unused-disk-feature"
        ));
    }

    /// KVM accepted the register, and then refused the saved state of the vCPU.
    #[test]
    #[ignore = "needs a lab host"]
    fn a_system_register_in_the_wrong_list_is_refused() {
        machine_state(include_bytes!(
            "../regressions/machine_state/efer-in-the-model-specific-registers"
        ));
    }

    /// The restored machine has the initial registers. The input was found on aarch64.
    #[test]
    #[ignore = "needs a lab host"]
    fn registers_of_an_unused_power_button_are_ignored() {
        machine_state(include_bytes!(
            "../regressions/machine_state/power-button-of-a-machine-with-acpi"
        ));
    }
}
