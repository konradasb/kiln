//! Tests with VM directories, but without VMs.

mod exclusion;
mod restoration;

use std::collections::BTreeMap;
use std::os::unix::net::UnixListener;
use std::process;
use std::time::{Duration, Instant, SystemTime};

use kiln_api::{HostProcess, StopReason, Vm, VmState};
use kiln_spec::VmSpec;
use kiln_test_files::TestDirectory;
use serde_json::json;

use super::*;
use crate::background::BackgroundVm;

/// A runtime directory, which does not exist before the first VM, in a directory for the test.
struct Scratch(
    RuntimeDirectory,
    #[expect(dead_code, reason = "removes the files on drop")] TestDirectory,
);

impl Scratch {
    fn new() -> Self {
        let directory = TestDirectory::new("runtime");
        let path = directory.join("runtime");
        Self(RuntimeDirectory::at(path), directory)
    }

    /// Returns the same runtime directory with this image store.
    fn with_store(mut self, store: ImageStore) -> Self {
        self.0.store = Some(store);
        self
    }

    /// Creates a VM directory, and keeps it.
    fn add(&self, name: &str) {
        let claim = self.0.vm(name).claim().unwrap();
        claim.directory().write_vm(&vm(name)).unwrap();
        claim.keep();
    }

    /// Returns the names of all VMs.
    fn names(&self) -> Vec<String> {
        let vms = self.0.vms().unwrap();
        vms.iter().map(|vm| vm.name().to_owned()).collect()
    }
}

#[test]
fn a_busy_process_does_not_block_the_commands() {
    let scratch = Scratch::new();
    let claim = scratch.0.vm("web").claim().unwrap();
    let vm = BackgroundVm::new(claim.directory().clone());
    assert_eq!(vm.process().unwrap(), None);
    let socket = claim.directory().api_socket();
    let listener = UnixListener::bind(&socket).unwrap();
    rustix::net::listen(&listener, 0).unwrap();
    // The connections fill the accept queue.
    assert_eq!(vm.process().unwrap(), Some(rustix::process::getpid()));
    let failure = (0..200).find_map(|_| vm.process().err()).unwrap();
    assert_eq!(failure.code, ErrorCode::ProcessNotAnswering);
}

#[test]
fn a_vm_whose_process_was_killed_has_the_metrics_of_its_state() {
    let scratch = Scratch::new();
    scratch.add("web");
    let vm = BackgroundVm::new(scratch.0.vm("web"));
    let document = vm.metrics().unwrap();
    let current = document.lines().filter(|line| line.ends_with(" 1"));
    let expected = [
        r#"kiln_vm_state{vm="web",state="stopped"} 1"#,
        r#"kiln_vm_stop_reason{vm="web",reason="failed"} 1"#,
    ];
    assert_eq!(current.collect::<Vec<_>>(), expected);
    // Another process has removed the VM.
    drop(scratch);
    assert!(vm.metrics().is_err());
}

fn vm(name: &str) -> Vm {
    Vm {
        name: name.to_owned(),
        state: VmState::Created,
        stop: None,
        panicked: false,
        memory: None,
        cpu: None,
        deadline: None,
        process: HostProcess { id: 1 },
        addresses: BTreeMap::new(),
        disks: BTreeMap::new(),
        lost_writes: BTreeMap::new(),
        spec: VmSpec::default(),
    }
}

/// Returns the error code of a failure.
fn code<T>(result: Result<T, Failure>) -> Option<ErrorCode> {
    result.err().map(|failure| failure.code)
}

#[test]
fn a_vm_is_found_by_a_unique_prefix_of_its_name() {
    let scratch = Scratch::new();
    assert_eq!(scratch.names(), [""; 0]);
    for name in ["web", "web-2", "database"] {
        scratch.add(name);
    }
    assert_eq!(scratch.names(), ["database", "web", "web-2"]);
    let find = |name| scratch.0.find(name).map(|vm| vm.name().to_owned());
    assert_eq!(find("d").unwrap(), "database");
    // An exact match takes precedence over longer names.
    assert_eq!(find("web").unwrap(), "web");
    assert_eq!(code(find("we")), Some(ErrorCode::AmbiguousName));
    assert_eq!(code(find("mail")), Some(ErrorCode::VmNotFound));
    assert_eq!(code(find("")), Some(ErrorCode::VmNotFound));
    // A path to a VM is not a name.
    for path in ["../kiln/web", "./web", "web/"] {
        assert_eq!(code(find(path)), Some(ErrorCode::VmNotFound), "{path}");
    }
}

#[test]
fn a_name_is_reserved_until_the_vm_is_removed() {
    let scratch = Scratch::new();
    let directory = scratch.0.vm("web");
    let claim = directory.clone().claim().unwrap();
    // The name is reserved before the VM exists and is listed.
    assert_eq!(code(directory.clone().claim()), Some(ErrorCode::NameTaken));
    assert_eq!(scratch.names(), [""; 0]);
    claim.directory().write_vm(&vm("web")).unwrap();
    assert_eq!(directory.read_vm().unwrap(), vm("web"));
    claim.keep();
    assert_eq!(code(directory.clone().claim()), Some(ErrorCode::NameTaken));
    let lock = directory.lock_after_end().unwrap().unwrap();
    directory.remove(&lock).unwrap();
    assert_eq!(scratch.names(), [""; 0]);
    assert!(directory.lock_after_end().unwrap().is_none());
    drop(directory.claim().unwrap());
}

#[test]
fn a_check_of_the_record_changes_nothing() {
    let scratch = Scratch::new();
    scratch.add("web");
    let directory = scratch.0.vm("web");
    let files = || {
        let entries = fs::read_dir(scratch.0.path.join("web")).unwrap();
        let mut files: Vec<_> = entries.map(|entry| entry.unwrap().file_name()).collect();
        files.sort();
        files
    };
    let before = files();
    directory.check_writable(&vm("web")).unwrap();
    assert_eq!(files(), before);
    assert_eq!(directory.read_vm().unwrap(), vm("web"));
    // A directory in place of the file simulates a full file system.
    fs::create_dir(scratch.0.path.join("web/vm.json.new")).unwrap();
    let failure = directory.check_writable(&vm("web")).unwrap_err();
    assert_eq!(failure.code, ErrorCode::RuntimeDirectoryNotUsable);
}

#[test]
fn a_device_that_cannot_be_recorded_is_not_added() {
    let scratch = Scratch::new();
    scratch.add("web");
    fs::create_dir(scratch.0.path.join("web/vm.json.new")).unwrap();
    let web = BackgroundVm::new(scratch.0.vm("web"));
    let new = json!({ "shares": [{ "path": "/does-not-exist" }] });
    let new = VmSpec::from_value(new).unwrap();
    // The check precedes the open of the directory and the request.
    let failure = web
        .add_devices(new, &mut |id| panic!("{id} was added"))
        .unwrap_err();
    assert_eq!(failure.code, ErrorCode::RuntimeDirectoryNotUsable);
}

#[test]
fn a_waiting_process_is_found_by_name_but_is_no_vm() {
    let scratch = Scratch::new();
    let claim = scratch.0.vm("web").claim().unwrap();
    claim.directory().mark_as_waiting().unwrap();
    assert_eq!(scratch.names(), [""; 0]);
    assert!(scratch.0.find("w").unwrap().is_waiting());
    // The standard input of this process is not the lock.
    let socket = claim.directory().api_socket();
    assert!(Claim::inherited(&socket).unwrap().is_none());

    // The VM counts even if the mark cannot be removed.
    claim.directory().write_vm(&vm("web")).unwrap();
    for _ in 0..2 {
        assert_eq!(scratch.names(), ["web"]);
        assert!(!scratch.0.find("web").unwrap().is_waiting());
        claim.directory().unmark_as_waiting();
    }
}

#[test]
fn a_new_vm_replaces_a_killed_process_that_waited() {
    let scratch = Scratch::new();
    let claim = scratch.0.vm("web").claim().unwrap();
    claim.directory().mark_as_waiting().unwrap();
    let directory = claim.keep();
    let claim = directory.claim().unwrap();
    assert!(!claim.directory().is_waiting());
}

#[test]
fn a_dropped_claim_removes_its_directory() {
    let scratch = Scratch::new();
    let claim = scratch.0.vm("web").claim().unwrap();
    VmDirectory::open_log(&claim.directory().kiln_log()).unwrap();
    drop(claim);
    assert_eq!(fs::read_dir(&scratch.0.path).unwrap().count(), 0);

    // Files of other programs are not removed.
    let claim = scratch.0.vm("web").claim().unwrap();
    let theirs = scratch.0.path.join("web/theirs");
    fs::write(&theirs, "").unwrap();
    drop(claim);
    assert!(theirs.exists());
    assert_eq!(scratch.names(), [""; 0]);
    drop(scratch.0.vm("web").claim().unwrap());
}

#[test]
fn unfinished_documents_are_removed_with_the_vm() {
    let scratch = Scratch::new();
    let claim = scratch.0.vm("web").claim().unwrap();
    // A write has failed because the file system is full, or a signal has ended the command.
    for name in ["vm.json.new", "store.new"] {
        fs::write(scratch.0.path.join("web").join(name), "{").unwrap();
    }
    drop(claim);
    assert_eq!(fs::read_dir(&scratch.0.path).unwrap().count(), 0);
}

#[test]
fn an_abandoned_directory_is_removed() {
    let scratch = Scratch::new();
    let path = |name: &str| scratch.0.path.join(name);
    // The process was killed at different moments. The last directory is too recent.
    for name in ["empty", "locked", "listening", "recent"] {
        fs::create_dir_all(path(name)).unwrap();
    }
    for file in ["locked/lock", "listening/lock", "recent/lock"] {
        fs::write(path(file), "").unwrap();
    }
    for file in ["api.sock.4711", "vm.json.new", "kiln.log"] {
        fs::write(path("listening").join(file), "").unwrap();
    }
    scratch.add("web");
    let starting = scratch.0.vm("starting").claim().unwrap();
    for name in ["empty", "locked", "listening", "web", "starting"] {
        let hour_ago = SystemTime::now() - Duration::from_secs(3600);
        let directory = fs::File::open(path(name)).unwrap();
        directory.set_modified(hour_ago).unwrap();
    }
    scratch.0.remove_abandoned().unwrap();
    let names = fs::read_dir(&scratch.0.path).unwrap();
    let mut names: Vec<_> = names.map(|entry| entry.unwrap().file_name()).collect();
    names.sort();
    assert_eq!(names, ["recent", "starting", "web"]);
    drop(starting);
}

#[test]
fn a_new_vm_replaces_an_abandoned_directory() {
    let scratch = Scratch::new();
    let path = scratch.0.path.join("web");
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("api.sock~4711"), "").unwrap();
    drop(scratch.0.vm("web").claim().unwrap());
    assert!(!path.exists());
}
