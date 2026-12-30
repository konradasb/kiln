//! Saved states that Kiln must refuse.

use std::thread;
use std::time::Duration;

use kiln_error_codes::ErrorCode;
use kiln_memory::{Backing, GuestMemory, x86_64_layout};
use kiln_spec::{SavedClock, VsockSpec};
use kiln_units::ByteSize;
use kiln_vmm::{MachineState, PausedMachine, RestingMachine, RestoredDisks};
use serde_json::Value;

use crate::restore::{save, scripted};
use crate::scratch_file::ScratchFile;

/// Makes a state invalid.
type Change = fn(&mut Value);

/// Invalid states of the processors and the clocks, which depend on the architecture.
#[cfg(target_arch = "x86_64")]
const PROCESSOR_CHANGES: [(&str, Change); 4] = [
    ("clocks that do not run", |state| {
        state["clocks"]["tsc_khz"] = 0.into();
    }),
    ("a register that no processor has", |state| {
        let register = serde_json::json!({ "index": 0x1234_5678, "value": 1 });
        state["vcpus"][0]["state"]["model"][0] = register;
    }),
    ("a feature that no processor has", |state| {
        let features = cpuid_answer(state, 1);
        let edx = features["edx"].as_u64().unwrap();
        features["edx"] = (edx | 1 << 20).into();
    }),
    ("a processor by the other vendor", |state| {
        let name = &mut cpuid_answer(state, 0)["ebx"];
        let [intel, amd] = [b"Genu", b"Auth"].map(|name| u32::from_le_bytes(*name));
        *name = if *name == amd { intel } else { amd }.into();
    }),
];

/// Invalid states of the processors and the clocks, which depend on the architecture.
#[cfg(target_arch = "aarch64")]
const PROCESSOR_CHANGES: [(&str, Change); 4] = [
    ("clocks of another frequency", |state| {
        state["clocks"]["counter_hz"] = 1.into();
    }),
    ("a register that no processor has", |state| {
        let registers = &mut state["vcpus"][0]["state"]["registers"];
        registers[0]["id"] = "0x12345678".into();
    }),
    ("no interrupt controller", |state| {
        state["board"]["interrupt_controller"] = Value::Null;
    }),
    ("an interrupt controller of another version", |state| {
        let distributor = &mut state["board"]["interrupt_controller"]["distributor"];
        distributor[0][1] = 0x1234_5678.into();
    }),
];

/// The changes that make a processor unsuitable. A check without a restore also detects them.
const UNSUITABLE: &[&str] = if cfg!(target_arch = "x86_64") {
    &[
        "clocks that do not run",
        "a feature that no processor has",
        "a processor by the other vendor",
    ]
} else {
    &["clocks of another frequency"]
};

/// Returns the CPUID leaf of the last vCPU for this function.
#[cfg(target_arch = "x86_64")]
fn cpuid_answer(state: &mut Value, function: u32) -> &mut Value {
    let vcpu = state["vcpus"].as_array_mut().unwrap().last_mut().unwrap();
    let mut answers = vcpu["cpuid"].as_array_mut().unwrap().iter_mut();
    answers
        .find(|answer| answer["function"] == function)
        .unwrap()
}

#[test]
#[ignore = "needs a lab host"]
fn an_invalid_state_is_refused() {
    let (output, socket) = (ScratchFile::new("wrong"), ScratchFile::new("wrong-vsock"));
    let mut spec = scripted("busybox sleep 60", output.path());
    // A drop of the vsock device removes a file, which a vCPU thread is not allowed to do. The
    // threads already exist when invalid devices are detected.
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.path().to_owned()),
        ..Default::default()
    });
    spec.cpu.max = Some(spec.cpu.count + 1);
    spec.name_devices();
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    thread::sleep(Duration::from_millis(200));
    let (good, memory) = save(running.pause().unwrap());
    let restore = |state: &Value, memory: &GuestMemory| {
        let state = serde_json::from_value(state.clone()).unwrap();
        RestingMachine::restore(
            state,
            memory.clone(),
            RestoredDisks::default(),
            SavedClock::CatchUp,
            None,
        )
    };
    let changes: [(&str, Change); 9] = [
        ("a vCPU less", |state| {
            state["vcpus"].as_array_mut().unwrap().pop();
        }),
        ("a clock less", |state| {
            state["clocks"]["vcpus"].as_array_mut().unwrap().pop();
        }),
        ("no hotplug registers of the vCPUs", |state| {
            let board = state["board"].as_object_mut().unwrap();
            board.remove("processors").unwrap();
        }),
        ("hotplug registers of a vCPU less", |state| {
            let vcpus = &mut state["board"]["processors"]["vcpus"];
            vcpus.as_array_mut().unwrap().pop().unwrap();
        }),
        ("a device less", |state| {
            state["board"]["virtio"].as_array_mut().unwrap().pop();
        }),
        ("devices in one slot", |state| {
            state["board"]["virtio"][1]["slot"] = 1.into();
        }),
        ("no such slot", |state| {
            state["board"]["virtio"][0]["slot"] = 200.into();
        }),
        ("devices swapped", |state| {
            let devices = state["board"]["virtio"].as_array_mut().unwrap();
            let first = devices[0]["transport"].take();
            devices[0]["transport"] = devices[1]["transport"].take();
            devices[1]["transport"] = first;
        }),
        ("addresses for large BARs in the RAM", |state| {
            let window = serde_json::json!({ "start": 1 << 20, "size": 1 << 20 });
            state["board"]["large_bar_window"] = window;
        }),
    ];
    let check = |state: &Value| {
        let state: MachineState = serde_json::from_value(state.clone()).unwrap();
        state.check_processor()
    };
    check(&good).unwrap();
    for (change, apply) in changes.into_iter().chain(PROCESSOR_CHANGES) {
        let mut wrong = good.clone();
        apply(&mut wrong);
        let error = restore(&wrong, &memory).unwrap_err();
        println!("{change}: {error}");
        assert_eq!(error.code(), ErrorCode::StateNotRestorable, "{change}");
        if UNSUITABLE.contains(&change) {
            let expected = error.to_string();
            assert_eq!(check(&wrong).unwrap_err().to_string(), expected, "{change}");
        }
    }
    let small = x86_64_layout(ByteSize::from_mib(64));
    let small = GuestMemory::new(&small, Backing::Private).unwrap();
    let error = restore(&good, &small).unwrap_err();
    assert_eq!(error.code(), ErrorCode::StateNotRestorable, "{error}");
    let _ = restore(&good, &memory).unwrap().wake();
}
