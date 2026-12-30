//! Tests of the preparation of children.

use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::{fs, thread};

use kiln_api::HostProcess;
use kiln_test_files::TestDirectory;
use kiln_unix_socket::receive_with_files;
use serde_json::json;

use super::*;

/// Returns a spec whose devices have IDs.
fn spec(document: serde_json::Value) -> VmSpec {
    let mut spec: VmSpec = serde_json::from_value(document).unwrap();
    spec.name_devices();
    spec
}

/// Returns a running VM with the name `web`.
fn running_vm(spec: VmSpec) -> Vm {
    Vm {
        name: "web".to_owned(),
        state: VmState::Running,
        stop: None,
        panicked: false,
        memory: None,
        cpu: None,
        deadline: None,
        process: HostProcess { id: 1 },
        addresses: BTreeMap::new(),
        disks: BTreeMap::new(),
        spec,
    }
}

/// Returns the options of a fork without children.
fn no_children() -> ForkOptions {
    ForkOptions {
        names: ChildNames::Given(Vec::new()),
        start: false,
        temporary_overlays: None,
        networks: BTreeMap::new(),
    }
}

#[test]
fn the_number_of_children_in_a_request_depends_on_their_files() {
    assert_eq!(children_at_once(&VmSpec::default()).unwrap(), 63);
    let network = json!({ "backend": "automatic" });
    let full = spec(json!({
        "networks": [network, network],
        "vsock": {},
        "disks": [{ "path": "/a", "overlay": "/b" }, { "path": "/c", "read_only": true }],
    }));
    // Each child requires 11 descriptors, and the VM itself 2.
    let expected = (MAX_PASSED_FILES - 2) / 11;
    assert_eq!(children_at_once(&full).unwrap(), expected);
}

#[test]
fn each_queue_of_a_network_card_requires_a_file() {
    // Beside those of the network, each child requires 4 descriptors.
    for (network, files) in [
        (json!({ "backend": "automatic", "queues": 4 }), 4 + 5),
        (json!({ "backend": "automatic", "queues": 64 }), 4 + 65),
        (json!({ "tap": "tap0", "queues": 4 }), 4 + 4),
        (json!({ "tap": "tap0", "queues": 4, "vhost": true }), 4 + 8),
        (json!({ "backend": "user" }), 4 + 1),
    ] {
        let count = children_at_once(&spec(json!({ "networks": [network] }))).unwrap();
        assert_eq!(count, MAX_PASSED_FILES / files);
    }
}

#[test]
fn a_child_with_too_many_files_is_refused() {
    let card = json!({ "backend": "automatic", "queues": 64 });
    let networks = |count| spec(json!({ "networks": vec![card.clone(); count] }));
    assert_eq!(children_at_once(&networks(3)).unwrap(), 1);
    let failure = children_at_once(&networks(4)).unwrap_err();
    assert_eq!(failure.code, ErrorCode::InvalidValue);
    assert!(
        failure.detail.contains("264 open files"),
        "{}",
        failure.detail
    );
}

#[test]
fn a_vm_that_remains_paused_is_reported_with_the_failure_of_its_fork() {
    let failure = |detail: &str| Failure {
        code: ErrorCode::HostExhausted,
        detail: detail.to_owned(),
        fix: None,
    };
    let details = |outcomes: Vec<Result<String, Failure>>| -> Vec<String> {
        let outcomes = outcomes.into_iter();
        let details = outcomes.map(|outcome| outcome.unwrap_or_else(|failure| failure.detail));
        details.collect()
    };
    let not_resumed = "cannot resume `web` after the fork: no memory";
    let forked = Err(failure("no child"));
    let outcomes = outcomes_of("web", forked, Err(failure("no memory"))).unwrap();
    assert_eq!(details(outcomes), ["no child", not_resumed]);
    let forked = Ok(vec![Ok("web-1".to_owned())]);
    let outcomes = outcomes_of("web", forked, Err(failure("no memory"))).unwrap();
    assert_eq!(details(outcomes), ["web-1", not_resumed]);

    let failed = outcomes_of("web", Err(failure("no child")), Ok(())).unwrap_err();
    assert_eq!(failed.detail, "no child");
}

#[test]
fn a_vm_whose_record_cannot_change_is_not_forked() {
    let files = TestDirectory::new("forking");
    let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
    let claim = directory.clone().claim().unwrap();
    let mut recorded = running_vm(VmSpec::default());
    let options = no_children();
    let vm = BackgroundVm::new(directory);
    let mut fork = || {
        let forked = vm.fork_once(
            Vec::new(),
            &options,
            &mut recorded,
            &mut OverlayNames::default(),
        );
        forked.unwrap_err().code
    };
    // The request for the fork fails, because there is no process.
    assert_ne!(fork(), ErrorCode::RuntimeDirectoryNotUsable);
    // A directory in place of the new record simulates a full file system.
    fs::create_dir(files.join("runtime/web/vm.json.new")).unwrap();
    assert_eq!(fork(), ErrorCode::RuntimeDirectoryNotUsable);
    drop(claim);
}

#[test]
fn a_child_that_the_process_does_not_report_has_failed() {
    let files = TestDirectory::new("forking");
    let runtime = RuntimeDirectory::at(files.join("runtime"));
    let directory = runtime.vm("web");
    let claim = directory.clone().claim().unwrap();
    let mut recorded = running_vm(VmSpec::default());

    // The process confirms the fork, but returns no children.
    let listener = UnixListener::bind(directory.api_socket()).unwrap();
    let body = json!({ "vm": recorded, "children": [] }).to_string();
    let process = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        // This closes the files of the child, which come with the first bytes of the request.
        receive_with_files(&connection, &mut [0; 4096], &mut Vec::new()).unwrap();
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        connection.write_all((head + &body).as_bytes()).unwrap();
        let _ = connection.read_to_end(&mut Vec::new());
    });
    let child = runtime.vm("web-1");
    let claims = vec![(0, child.clone().claim().unwrap())];
    let vm = BackgroundVm::new(directory);
    let names = &mut OverlayNames::default();
    let outcomes = vm.fork_once(claims, &no_children(), &mut recorded, names);
    let failures: Vec<_> = outcomes
        .unwrap()
        .into_iter()
        .map(Result::unwrap_err)
        .collect();
    let details: Vec<_> = failures.iter().map(|failure| &failure.detail).collect();
    assert_eq!(
        details,
        ["cannot create the child `web-1`: no process was created"]
    );
    assert!(!child.api_socket().exists());
    drop(vm);
    process.join().unwrap();
    drop(claim);
}

#[test]
fn a_new_overlay_with_data_survives_the_end_of_the_process() {
    let files = TestDirectory::new("forking");
    let directory = RuntimeDirectory::at(files.join("runtime")).vm("web");
    let claim = directory.clone().claim().unwrap();
    let [old, new] = ["web.overlay", "web.overlay.1"].map(|name| files.join(name));
    fs::write(&old, "old").unwrap();
    let disks = json!([{ "path": "/disk", "overlay": old }]);
    let mut recorded = running_vm(spec(json!({ "disks": disks })));
    directory.write_vm(&recorded).unwrap();

    // The process switches to the new overlay, and is killed before its response.
    let listener = UnixListener::bind(directory.api_socket()).unwrap();
    let written = new.clone();
    let process = thread::spawn(move || {
        let (mut connection, _) = listener.accept().unwrap();
        connection.read_exact(&mut [0]).unwrap();
        fs::write(written, "of the guest").unwrap();
    });
    let vm = BackgroundVm::new(directory.clone());
    let names = &mut OverlayNames::default();
    let forked = vm.fork_once(Vec::new(), &no_children(), &mut recorded, names);
    process.join().unwrap();
    assert!(forked.is_err());
    assert_eq!(fs::read(&new).unwrap(), b"of the guest");
    let disk = &directory.read_vm().unwrap().spec.disks[0];
    assert_eq!(disk.overlay, Some(new));
    assert_eq!(disk.layers, [old]);
    drop(claim);
}
