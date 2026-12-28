//! The state of vhost-user back ends in snapshots and migrations.
//!
//! The back end is a console whose state is the whole output of the guest. The kernel may print
//! messages there too, so the tests only look for their own words.

use std::path::Path;
use std::sync::{Arc, Mutex};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_vhost_user::{Service, StateFault, TestBackEnd};
use kiln_vmm::{Action, Vm, VmState};
use serde_json::{Value, json};

use crate::confined_vm::ConfinedVm;
use crate::migration::migrate;
use crate::snapshots::{Directory, outcome, restore_with};
use crate::vhost_user::{FEATURES, device, spec, start};
use crate::vhost_user_log::LOGGING;
use crate::vsock::ask;

/// `VHOST_USER_PROTOCOL_F_DEVICE_STATE`.
const DEVICE_STATE: u64 = 1 << 19;

/// The output of a console.
#[derive(Clone)]
struct Output(Arc<Mutex<Vec<u8>>>);

impl Output {
    /// Returns the output of a guest that has printed this word.
    fn new(word: &str) -> Self {
        Self(Arc::new(Mutex::new(word.into())))
    }

    /// Returns the back end of the console.
    fn service(&self) -> Service {
        Service::Console(Arc::clone(&self.0))
    }

    /// Returns whether the output contains a word.
    fn contains(&self, word: &str) -> bool {
        String::from_utf8_lossy(&self.0.lock().unwrap()).contains(word)
    }
}

/// Has the guest print a word to the console. The command ends when the back end has the word.
fn print(socket: &Path, word: &str) {
    let command = format!("echo {word} >/dev/hvc0 && echo printed");
    assert_eq!(ask(socket, &command), "printed\n\nexit 0\n");
}

/// Returns the overrides for a console with a back end at this socket.
fn with_console_at(socket: &Path) -> Value {
    json!({ "vhost_user": { "vhost0": { "socket": socket } } })
}

/// Tries to save a running VM.
fn save(vm: &mut Vm, name: &str) -> Result<Directory, ErrorCode> {
    let directory = Directory::new(name);
    let saved = vm.save(directory.files()).and_then(|()| outcome(vm));
    saved.map_err(|error| error.code())?;
    Ok(directory)
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_back_end_continues_with_its_state() {
    let files = Directory::new("vhost-user-state");
    let [path, other] = ["console", "other"].map(|name| files.0.join(name));
    let output = Output::new("");
    let _back_end = TestBackEnd::start(&path, output.service(), FEATURES);
    let (spec, socket) = spec(&files, device("console", &path));
    let vm = ConfinedVm::new(start(spec), ThreadKind::Control);
    print(&socket, "before");
    let directory = Directory::new("vhost-user-state-saved");
    let target = directory.files();
    vm.call(|vm| vm.save(target)).unwrap();
    vm.wait_for_snapshot();
    print(&socket, "between");
    assert!(output.contains("before") && output.contains("between"));
    drop(vm);

    let output = Output::new("unrelated");
    let back_end = TestBackEnd::start_without(DEVICE_STATE, &other, output.service(), FEATURES);
    let refused = restore_with(&directory, with_console_at(&other)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::BackEndNotUsable, "{refused}");
    drop(back_end);
    let _back_end = TestBackEnd::start(&other, output.service(), FEATURES);
    let mut vm = restore_with(&directory, with_console_at(&other)).unwrap();
    assert!(output.contains("before"));
    assert!(!output.contains("between") && !output.contains("unrelated"));
    vm.act(Action::Resume).unwrap();
    print(&socket, "after");
    assert!(output.contains("after"));
}

#[test]
#[ignore = "needs a lab host"]
fn the_state_of_a_back_end_moves_with_the_guest() {
    let files = Directory::new("vhost-user-state-moved");
    let [path, other, vsock] = ["console", "other", "second"].map(|name| files.0.join(name));
    let _back_end = TestBackEnd::start(&path, Output::new("").service(), LOGGING);
    let output = Output::new("unrelated");
    let _other_back_end = TestBackEnd::start(&other, output.service(), LOGGING);
    let (spec, socket) = spec(&files, device("console", &path));
    let mut source = start(spec);
    print(&socket, "before");
    let mut overrides = with_console_at(&other);
    overrides["vsock"] = json!({ "socket": vsock });
    let (sent, arrived) = migrate(&mut source, overrides);
    assert_eq!(sent, Ok(()));
    let _destination = arrived.unwrap();
    print(&vsock, "after");
    assert!(output.contains("before") && output.contains("after"));
    assert!(!output.contains("unrelated"));
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_continues_if_its_back_end_cannot_save_its_state() {
    let files = Directory::new("vhost-user-state-kept");
    let path = files.0.join("console");
    let output = Output::new("");
    let back_end = TestBackEnd::start(&path, output.service(), FEATURES);
    let (spec, socket) = spec(&files, device("console", &path));
    let mut vm = start(spec);
    print(&socket, "before");
    back_end.set_state_fault(Some(StateFault::Failed));
    let refused = save(&mut vm, "vhost-user-state-failed").map(|_| ());
    assert_eq!(refused, Err(ErrorCode::BackEndNotUsable));
    print(&socket, "between");
    back_end.set_state_fault(None);
    save(&mut vm, "vhost-user-state-later").unwrap();
    print(&socket, "after");
    let words = ["before", "between", "after"];
    assert_eq!(words.map(|word| output.contains(word)), [true; 3]);
    assert_eq!(back_end.connection_count(), 1);
}

#[test]
#[ignore = "needs a lab host"]
fn a_back_end_that_cannot_save_its_state_prevents_a_snapshot() {
    let files = Directory::new("vhost-user-no-state");
    let path = files.0.join("console");
    let service = Output::new("").service();
    let _back_end = TestBackEnd::start_without(DEVICE_STATE, &path, service, FEATURES);
    let (spec, _) = spec(&files, device("console", &path));
    let mut at_panic = spec.clone();
    at_panic.lifecycle.panic_snapshot = Some(files.0.join("panic"));
    let refused = Vm::new(at_panic, None).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::BackEndNotUsable, "{refused}");

    let mut vm = start(spec);
    let refused = save(&mut vm, "vhost-user-refused").map(|_| ());
    assert_eq!(refused, Err(ErrorCode::HiddenByBackEnd));
    assert_eq!(vm.state(), VmState::Running);
}
