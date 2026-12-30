//! Linux guests with the Hyper-V interface, which exists for Windows.

use kiln_hypervisor::{HYPER_V_INTERFACE, HYPER_V_SIGNATURE};
use kiln_spec::{MemoryLoad, SerialOutput, VsockSpec};
use kiln_vmm::{Action, Vm};

use crate::machine::spec_with_root;
use crate::released_snapshots::state;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{restore, save_paused};
use crate::vsock::ask;

#[test]
#[ignore = "needs a lab host"]
fn linux_prefers_the_interface_of_kvm_also_after_a_restore() {
    let socket = ScratchFile::new("hyper-v-socket");
    let socket = socket.path();
    let mut spec = spec_with_root();
    spec.cpu.count = 2;
    spec.cpu.hyper_v = true;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..VsockSpec::default()
    });
    spec.name_devices();
    let mut vm = Vm::new(spec, None).unwrap();
    vm.act(Action::Start).unwrap();
    let log = ask(socket, "busybox dmesg");
    assert!(log.contains("Hypervisor detected: KVM"), "{log}");
    assert!(log.contains("kvm-clock: Using msrs"), "{log}");

    vm.act(Action::Pause).unwrap();
    let snapshot = save_paused(&mut vm, "hyper-v");
    let (_, saved) = state(&snapshot.0);
    for vcpu in saved["vcpus"].as_array().unwrap() {
        let mut leaves = vcpu["cpuid"].as_array().unwrap().iter();
        // Linux does not log this interface, because it prefers the other one.
        let interface = leaves.find(|leaf| leaf["function"] == HYPER_V_INTERFACE);
        assert_eq!(interface.unwrap()["eax"], HYPER_V_SIGNATURE);
    }
    vm.kill();
    // The socket is free only after this.
    drop(vm);
    let mut vm = restore(&snapshot, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    let processors = ask(socket, "busybox nproc");
    assert!(processors.starts_with("2\n"), "{processors}");
}
