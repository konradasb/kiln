//! Tests of the checks of an untrusted state, which need no hypervisor.

use kiln_error_codes::ErrorCode;
use kiln_memory::{FileAccess, FileToAttach, RamRange};
use kiln_test_files::unlinked_file;
use kiln_units::{ByteSize, GuestAddress};
use serde_json::{Value, json};

use super::*;

/// The states that released versions have saved.
#[cfg(target_arch = "x86_64")]
const RELEASED: [&[u8]; 6] = [
    include_bytes!("../../../../tests/snapshots/0.2/full/state"),
    include_bytes!("../../../../tests/snapshots/0.2/incremental/state"),
    include_bytes!("../../../../tests/snapshots/0.3/full/state"),
    include_bytes!("../../../../tests/snapshots/0.3/incremental/state"),
    include_bytes!("../../../../tests/snapshots/1.0/full/state"),
    include_bytes!("../../../../tests/snapshots/1.0/incremental/state"),
];

/// Returns the state of a guest with 256 MiB of RAM.
#[cfg(target_arch = "x86_64")]
fn saved_state() -> Value {
    let (_, state) = kiln_snapshot::read_state(RELEASED[4]).unwrap();
    state
}

/// Returns the state of a guest with 256 MiB of RAM.
#[cfg(target_arch = "aarch64")]
fn saved_state() -> Value {
    json!({
        "spec": { "boot": { "kernel": "/unused" }, "memory": { "size": "256MiB" } },
        "vcpus": [{ "state": { "run_state": "running", "registers": [] } }],
        "clocks": {
            "wall_ns": 0,
            "counter_hz": kiln_hypervisor::counter_frequency(),
            "vcpus": [{ "virtual_counter": 0, "physical_counter": null }],
        },
        "board": BoardState::default(),
    })
}

/// Checks a state with this window for large BARs, with an image of 2 MiB at `image`.
fn check(state: &Value, window: (u64, u64), image: Option<u64>) -> Result<(), MachineError> {
    let mut state = state.clone();
    let (start, size) = window;
    state["board"]["large_bar_window"] = json!({ "start": start, "size": size });
    let state: MachineState = serde_json::from_value(state).unwrap();
    let memory = MemoryLayout::of_state(&state).unwrap().allocate().unwrap();
    let size = ByteSize::from_mib(2);
    let file = unlinked_file(&vec![0; size.as_usize()]);
    if let Some(start) = image {
        let file = FileToAttach {
            file: &file,
            size,
            access: FileAccess::ReadOnly,
            start: Some(GuestAddress::new(start)),
        };
        memory.attach_files(&[file]).unwrap();
    }
    check_state(&state, &memory)
}

#[cfg(target_arch = "x86_64")]
#[test]
fn the_states_of_all_releases_pass_the_check() {
    for file in RELEASED {
        let (_, state) = kiln_snapshot::read_state::<MachineState>(file).unwrap();
        let memory = MemoryLayout::of_state(&state).unwrap().allocate().unwrap();
        check_state(&state, &memory).unwrap();
    }
}

#[test]
fn a_window_that_is_not_behind_the_memory_is_refused() {
    const GIB: u64 = 1 << 30;
    let refused = |state: &Value, window, image| {
        let error = check(state, window, image).unwrap_err();
        println!("{window:x?}: {error}");
        error.code()
    };
    let layout_of = |state: &Value| {
        let state: MachineState = serde_json::from_value(state.clone()).unwrap();
        MemoryLayout::of_state(&state).unwrap().allocate().unwrap()
    };
    let end_of = |range: RamRange| range.start.checked_add(range.size).unwrap().as_u64();
    let state = saved_state();
    let ram = layout_of(&state).boot_ranges().last().unwrap();
    // The addresses of the RAM depend on the architecture.
    let behind = end_of(ram).max(4 * GIB);
    check(&state, (behind, GIB), None).unwrap();
    for start in [0, ram.start.as_u64(), end_of(ram) - 1, behind - 1] {
        let code = refused(&state, (start, GIB), None);
        assert_eq!(code, ErrorCode::StateNotRestorable, "{start:#x}");
    }

    // The range for hotplug memory has no RAM yet.
    let mut growing = state.clone();
    growing["spec"]["memory"]["max"] = "8GiB".into();
    growing["memory"] = json!({ "boot_size": "256MiB", "blocks": [] });
    let range = layout_of(&growing).pluggable().unwrap().range;
    let end = end_of(range);
    check(&growing, (end, GIB), None).unwrap();
    for start in [range.start.as_u64(), end - 1] {
        let code = refused(&growing, (start, GIB), None);
        assert_eq!(code, ErrorCode::StateNotRestorable, "{start:#x}");
    }

    let image = Some(64 * GIB);
    check(&state, (65 * GIB, GIB), image).unwrap();
    let code = refused(&state, (64 * GIB, GIB), image);
    assert_eq!(code, ErrorCode::AddressesTooShort);
}

/// The hypervisor of a Mac supports fewer vCPUs than a spec permits. KVM supports more.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "needs Hypervisor.framework"]
fn more_vcpus_than_the_hypervisor_supports_are_refused() {
    let mut state = saved_state();
    for (field, cpu) in [
        ("count", json!({ "count": 255 })),
        ("max", json!({ "count": 1, "max": 255 })),
    ] {
        state["spec"]["cpu"] = cpu;
        let state: MachineState = serde_json::from_value(state.clone()).unwrap();
        let memory = MemoryLayout::of_state(&state).unwrap().allocate().unwrap();
        let disks = crate::RestoredDisks::default();
        let restored = RestingMachine::restore(state, memory, disks, SavedClock::CatchUp, None);
        let error = restored.unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidValue, "{error}");
        let expected =
            format!("`cpu.{field}`: 255 is invalid: the hypervisor of this host supports at most ");
        assert!(error.to_string().starts_with(&expected), "{error}");
    }
}
