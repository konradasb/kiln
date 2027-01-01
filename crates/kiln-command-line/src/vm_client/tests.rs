//! Tests of the client with simulated processes.

use std::cell::RefCell;
use std::io::{Read, Write};
use std::os::unix::net::UnixListener;
use std::{fs, thread};

use kiln_api::Problem;
use kiln_test_files::TestDirectory;
use serde_json::json;

use super::*;
use crate::background::tests::running_vm;

/// Answers the next request with this response. Returns the connection.
fn respond(listener: &UnixListener, response: &str) -> UnixStream {
    let (mut connection, _) = listener.accept().unwrap();
    assert_ne!(connection.read(&mut [0; 4096]).unwrap(), 0);
    connection.write_all(response.as_bytes()).unwrap();
    connection
}

/// Migrates a VM whose process ends the connection in place of a response to the request for
/// the migration. `has_ended` selects whether the process itself ends too.
fn interrupted_migration(has_ended: bool) -> Failure {
    let files = TestDirectory::new("interrupted-migration");
    let [source, destination] = ["source", "destination"].map(|name| files.join(name));
    let listeners = [&source, &destination].map(|path| UnixListener::bind(path).unwrap());
    let client = VmClient::new(Client::new(&source), "web".into(), "web".into());
    let vm = serde_json::to_string(&running_vm(VmSpec::default())).unwrap();
    let description = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{vm}",
        vm.len()
    );
    let processes = thread::spawn(move || {
        let [at_source, at_destination] = listeners;
        drop(respond(&at_source, &description));
        let upgrade = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n\
                       Upgrade: kiln-migration\r\n\r\n";
        let _migration = respond(&at_destination, upgrade);
        if has_ended {
            let (mut connection, _) = at_source.accept().unwrap();
            fs::remove_file(source).unwrap();
            drop(at_source);
            assert_ne!(connection.read(&mut [0; 4096]).unwrap(), 0);
        } else {
            drop(respond(&at_source, ""));
            drop(respond(&at_source, &description));
        }
    });
    let options = MigrationOptions::default();
    let migrated = client.migrate(&Client::new(&destination), &options);
    processes.join().unwrap();
    migrated.unwrap_err()
}

#[test]
fn the_end_of_the_source_during_a_migration_leaves_the_outcome_unknown() {
    let failure = interrupted_migration(true);
    assert_eq!(failure.code, ErrorCode::MigrationOutcomeUnknown);
    assert!(failure.detail.contains("may run at the destination"));
    assert!(failure.fix.unwrap().contains("`kiln start web`"));
    let failure = interrupted_migration(false);
    assert_eq!(failure.code, ErrorCode::ProcessNotAnswering);
}

#[test]
fn an_id_takes_precedence_over_the_same_tag() {
    let shares = ["data", "net0", "fast", "tools", "host0", "src"];
    let shares = shares.map(|tag| json!({ "tag": tag, "path": "/src" }));
    let spec = json!({
        "disks": [{ "id": "data", "path": "/data" }],
        "networks": [{ "id": "net0", "tap": "tap0" }],
        "vhost_user": [{ "id": "fast", "type": "block", "socket": "/socket" }],
        "pmem": [{ "id": "tools", "path": "/tools" }],
        "host_devices": [{ "id": "host0", "address": "0000:01:00.0" }],
        "shares": shares,
    });
    let spec: VmSpec = serde_json::from_value(spec).unwrap();
    for (id, kind) in [
        ("data", Some(DeviceKind::Disk)),
        ("net0", Some(DeviceKind::Network)),
        ("fast", Some(DeviceKind::VhostUser)),
        ("tools", Some(DeviceKind::Pmem)),
        ("host0", Some(DeviceKind::Host)),
        ("src", Some(DeviceKind::Share)),
        ("missing", None),
    ] {
        assert_eq!(kind_of(id, &spec), kind, "{id}");
    }
}

#[test]
fn a_failure_before_a_repeated_request_does_not_hide_the_first_one() {
    let interrupted = || ClientError::Interrupted(io::ErrorKind::ConnectionReset.into());
    let unsent = || ClientError::Overlay {
        path: "/merged".into(),
        source: io::ErrorKind::InvalidInput.into(),
    };
    let ask_with = |errors: Vec<ClientError>| {
        let errors = RefCell::new(errors.into_iter());
        ask(|| Err::<(), _>(errors.borrow_mut().next().unwrap())).unwrap_err()
    };
    assert!(leaves_files_unused(&ask_with(vec![unsent()])));
    // The VM may have received the first request.
    assert!(!leaves_files_unused(&ask_with(vec![
        interrupted(),
        unsent()
    ])));
}

#[test]
fn a_stopped_vm_has_the_command_for_its_start() {
    let client = |label: &str| VmClient::new(Client::new("none"), "web".into(), label.into());
    let problem = |detail: &str| {
        let problem = Problem::new(ErrorCode::StateNotAllowed, detail);
        ClientError::Problem(Box::new(problem))
    };
    for (detail, expected) in [
        (
            "the VM is stopped and cannot pause",
            "`web` is stopped and cannot pause",
        ),
        ("the VM has stopped", "`web` has stopped"),
    ] {
        let failure = client("web").failure(problem(detail));
        assert_eq!(failure.detail, expected);
        assert!(failure.fix.unwrap().contains("`kiln start web`"));
    }
    for (label, detail) in [
        ("web", "the VM is created and cannot pause"),
        ("/run/web.sock", "the VM has stopped"),
        ("https://10.0.0.2:7443", "the VM has stopped"),
    ] {
        let failure = client(label).failure(problem(detail));
        assert_eq!((failure.detail.as_str(), failure.fix), (detail, None));
    }
}
