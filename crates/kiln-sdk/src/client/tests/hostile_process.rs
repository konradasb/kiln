//! Tests with a process that a guest has compromised, or that no longer responds.

use kiln_test_files::TestDirectory;
use kiln_unix_socket::MAX_PASSED_FILES;

use super::*;
use crate::ForkOptions;

/// The time limit of a request that must not need it.
const PATIENCE: Duration = Duration::from_secs(10);

/// Answers one connection after another with these responses. Each stays open until the client
/// closes it. Returns a client for the server.
pub(super) fn answer_with(answers: Vec<String>) -> (Client, JoinHandle<()>) {
    let socket = socket();
    let listener = UnixListener::bind(&socket).unwrap();
    let path = socket.clone();
    let thread = thread::spawn(move || {
        for answer in answers {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            assert_ne!(stream.read(&mut request).unwrap(), 0);
            stream.write_all(answer.as_bytes()).unwrap();
            // A client that has not read everything resets the connection.
            let _ = stream.read(&mut request);
        }
        fs::remove_file(path).unwrap();
    });
    (Client::new(socket).with_timeout(PATIENCE), thread)
}

#[test]
fn a_wait_for_a_removal_ends_without_a_response() {
    let (client, server) = answer_with(vec![String::new()]);
    let started = Instant::now();
    let waited = client.wait_for_removal("web", "disk0", Duration::from_millis(1));
    assert!(matches!(waited, Err(Error::TimedOut)), "{waited:?}");
    assert!(started.elapsed() < PATIENCE);
    server.join().unwrap();
}

#[test]
fn an_unexpected_kind_of_response_is_refused() {
    const EVENTS: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n";
    const UPGRADE: &str = "HTTP/1.1 101 X\r\nConnection: Upgrade\r\nUpgrade: x\r\n\r\n";
    let answers = [UPGRADE, EVENTS, UPGRADE, EVENTS];
    let (client, server) = answer_with(answers.map(ToOwned::to_owned).into());
    let errors = [
        client.vm("web").unwrap_err(),
        client.vm("web").unwrap_err(),
        client.events("web", None).unwrap_err(),
        client.console("web").unwrap_err(),
    ];
    for error in errors {
        assert!(matches!(error, Error::InvalidResponse(_)), "{error}");
    }
    server.join().unwrap();
}

#[test]
fn a_disk_id_that_is_no_file_name_is_refused() {
    let served = Served::start();
    let mut vm = served.client.create(&request("/vmlinux")).unwrap();
    let longest = "a".repeat(5000);
    let directory = TestDirectory::new("sdk-disk-ids");
    for id in ["", "/../../other", "a/b", "a\0b", &longest] {
        vm.spec.disks = vec![DiskSpec {
            id: Some(id.to_owned()),
            temporary_overlay: Some("/overlays".into()),
            ..DiskSpec::new("/disk")
        }];
        let document = serde_json::to_string(&vm).unwrap();
        let length = document.len();
        let answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{document}");
        let (client, answering) = answer_with(vec![answer]);
        let new = directory.join("snapshot");
        let saved = client.create_snapshot("web", &new, &SnapshotOptions::default());
        assert!(
            matches!(saved, Err(Error::InvalidResponse(_))),
            "{id:?}: {saved:?}"
        );
        assert!(!new.exists());
        answering.join().unwrap();
    }
}

#[test]
fn too_many_disks_are_refused_before_their_files_are_created() {
    let served = Served::start();
    let client = &served.client;
    let disk = DiskSpec {
        temporary_overlay: Some("/nothing".into()),
        ..DiskSpec::new("/disk")
    };
    let mut spec = VmSpec {
        name: Some("web".to_owned()),
        disks: vec![disk; MAX_PASSED_FILES],
        ..VmSpec::default()
    };
    spec.name_devices();
    client.create(&CreateVm::new(spec).started()).unwrap();
    // The first attempt to create a file would fail.
    let directory = Path::new("/nothing/snapshot");
    let saved = client.create_snapshot("web", directory, &SnapshotOptions::default());
    let error = saved.unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
    let forked = client.fork("web", Vec::new(), &ForkOptions::default());
    let error = forked.unwrap_err();
    assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
}
