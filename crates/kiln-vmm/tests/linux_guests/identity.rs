//! The identity of copied guests.

use std::path::Path;

use kiln_memory::GuestMemory;
use kiln_spec::{SavedClock, SerialOutput, VmSpec, VsockSpec};
use kiln_vmm::{PausedMachine, RestingMachine, RestoredDisks, RunningMachine};
use serde_json::Value;

use crate::machine::spec_with_root;
use crate::restore::{copy, save};
use crate::scratch_file::ScratchFile;
use crate::vsock::ask;

/// The kernel message about a reseeded random number generator.
const RESEEDED: &str = "crng reseeded due to virtual machine fork";

/// Returns a guest that runs commands from this socket.
pub(crate) fn listening(socket: &Path) -> VmSpec {
    let mut spec = spec_with_root();
    spec.cpu.count = 2;
    spec.serial.output = SerialOutput::None;
    spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.to_owned()),
        ..Default::default()
    });
    spec.name_devices();
    spec
}

/// Restores a guest.
fn restore(state: &Value, memory: GuestMemory) -> RunningMachine {
    let state = serde_json::from_value(state.clone()).unwrap();
    let machine = RestingMachine::restore(
        state,
        memory,
        RestoredDisks::default(),
        SavedClock::CatchUp,
        None,
    )
    .unwrap();
    machine.wake().resume().unwrap()
}

/// The identity of a machine as seen by its guest.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Seen {
    /// The fields of the `VMClock` page that differ between machines: the sequence counter, the
    /// disruption marker and the generation counter.
    pub(crate) numbers: [String; 3],
    /// Random bytes.
    pub(crate) random: String,
    /// The number of times that the kernel has reseeded its random number generator.
    pub(crate) reseeded: usize,
}

/// Waits up to five seconds until a copy has processed the notification. Random numbers before that
/// time can be equal in two copies.
pub(crate) fn wait_for_reseeding(socket: &Path) {
    ask(
        socket,
        &format!(
            "for try in $(busybox seq 500); do \
             busybox dmesg | busybox grep -q '{RESEEDED}' && break; \
             busybox sleep 0.01; done"
        ),
    );
}

/// Returns the identity that a guest sees.
pub(crate) fn look(socket: &Path) -> Seen {
    let random = ask(
        socket,
        "busybox head -c 32 /dev/urandom | busybox sha256sum",
    );
    let page = ask(
        socket,
        "busybox head -c 112 /dev/vmclock0 | busybox hexdump -v -e '1/1 \"%02x\"'",
    );
    let field = |offset: usize, size: usize| page[offset * 2..(offset + size) * 2].to_owned();
    assert_eq!(field(0, 4), "56434c4b", "{page}");
    let log = ask(socket, "busybox dmesg");
    Seen {
        numbers: [field(12, 4), field(16, 8), field(104, 8)],
        random,
        reseeded: log.matches(RESEEDED).count(),
    }
}

#[test]
#[ignore = "needs a lab host"]
fn copies_of_a_guest_detect_that_they_are_copies() {
    detect_copies("copies", false);
}

#[test]
#[ignore = "needs a lab host"]
fn copies_of_a_guest_with_hotplug_detect_that_they_are_copies() {
    // On aarch64, this guest finds its identity through ACPI.
    detect_copies("acpi-copies", true);
}

/// Copies a guest with or without hotplug, whose socket has this name, and compares the identities.
fn detect_copies(name: &str, hotplug: bool) {
    let socket = ScratchFile::new(name);
    let mut spec = listening(socket.path());
    spec.lifecycle.hotplug = hotplug;
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    let first = look(socket.path());
    assert_eq!(first.reseeded, 0, "{first:?}");
    // A pause does not change the identity.
    let running = running.pause().unwrap().resume().unwrap();
    let paused = look(socket.path());
    assert_eq!((&paused.numbers, paused.reseeded), (&first.numbers, 0));

    let (state, memory) = save(running.pause().unwrap());
    let mut seen = vec![first];
    for guest_cid in [3, 4242] {
        // The guest responds only if it knows its CID, whether that is unchanged or not.
        let mut state = state.clone();
        state["spec"]["vsock"]["cid"] = guest_cid.into();
        let running = restore(&state, copy(&memory));
        wait_for_reseeding(socket.path());
        let copied = look(socket.path());
        assert_eq!(copied.reseeded, 1, "{copied:?}");
        drop(running);
        for other in &seen {
            assert_ne!(other.random, copied.random);
            let pairs = other.numbers.iter().zip(&copied.numbers);
            assert!(pairs.into_iter().all(|(one, two)| one != two), "{seen:?}");
        }
        seen.push(copied);
    }
    println!("{seen:#?}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_copied_twice_without_running_is_notified_once() {
    let socket = ScratchFile::new("told-once");
    let spec = listening(socket.path());
    let running = PausedMachine::new(spec, None).unwrap().resume().unwrap();
    look(socket.path());
    let (state, memory) = save(running.pause().unwrap());
    // The guest is saved again before it runs.
    let restored = serde_json::from_value(state).unwrap();
    let machine = RestingMachine::restore(
        restored,
        memory,
        RestoredDisks::default(),
        SavedClock::CatchUp,
        None,
    )
    .unwrap();
    let (state, memory) = save(machine.wake());
    let running = restore(&state, memory);
    wait_for_reseeding(socket.path());
    assert_eq!(look(socket.path()).reseeded, 1);
    drop(running);
}
