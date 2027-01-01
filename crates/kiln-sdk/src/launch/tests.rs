use std::os::unix::net::UnixListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::{fs, iter};

use kiln_api::{CreateVm, Server as ApiServer, SimulatedService, SnapshotFormats, Version};
use kiln_test_files::TestDirectory;

use super::*;

/// A shell script in place of `kiln`. The launch appends its arguments to those of the script.
fn script(text: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", text, "kiln"]);
    command
}

/// Waits until a file has content, and returns it.
fn content_of(file: &Path) -> String {
    let started = Instant::now();
    loop {
        if let Ok(content) = fs::read_to_string(file)
            && content.ends_with('\n')
        {
            return content.trim_end().to_owned();
        }
        assert!(started.elapsed() < READY_TIMEOUT, "{}", file.display());
        thread::sleep(INTERVAL);
    }
}

/// Ends a server on drop, also after a failure of the test.
struct End(Arc<AtomicBool>);

impl Drop for End {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Serves the API at a socket while `during` runs. The server starts once a script has written its
/// launch ID to a file, and reports the ID that `reported` makes of it.
fn with_server<T>(
    socket: &Path,
    id: &Path,
    reported: impl FnOnce(String) -> Option<String> + Send,
    during: impl FnOnce() -> T,
) -> T {
    let is_over = Arc::new(AtomicBool::new(false));
    thread::scope(|scope| {
        let ends = Arc::clone(&is_over);
        scope.spawn(move || {
            let version = Version {
                launch_id: reported(content_of(id)),
                ..Version::new("1.2.3", &[], SnapshotFormats::default())
            };
            let mut server = ApiServer::bind(socket, version).unwrap();
            let mut service = SimulatedService::default();
            while !ends.load(Ordering::Relaxed) {
                server.serve(&mut service);
                thread::sleep(Duration::from_micros(100));
            }
        });
        let _end = End(is_over);
        during()
    })
}

/// A script that writes its launch ID to the file `id` in this directory.
fn script_with_id(directory: &TestDirectory, then: &str) -> Command {
    let file = directory.join("id");
    script(&format!(
        "echo \"${{3#--launch-id=}}\" >'{}'; {then}",
        file.display()
    ))
}

#[test]
fn the_new_process_is_recognised_by_its_id() {
    let directory = TestDirectory::new("sdk-launch-own");
    let socket = directory.join("api");
    let mut command = script_with_id(&directory, "exec sleep 60");
    let launched = with_server(&socket, &directory.join("id"), Some, || {
        launch(&mut command, &socket)
    });
    let (mut process, _) = launched.unwrap();
    process.kill().unwrap();
    process.wait().unwrap();
}

/// The server is a process behind the script, which does not pass SIGKILL on.
#[test]
fn a_kill_deletes_the_vm_behind_a_wrapper() {
    let directory = TestDirectory::new("sdk-kill-wrapper");
    let socket = directory.join("api");
    let mut command = script_with_id(&directory, "exec sleep 60");
    with_server(&socket, &directory.join("id"), Some, || {
        let (client, mut process) = Client::launch(&mut command, &socket).unwrap();
        let spec = serde_json::from_str(r#"{ "name": "web", "boot": { "kernel": "/k" } }"#);
        let request = CreateVm::new(spec.unwrap());
        client.create(&request).unwrap();
        // A client of another launch must not delete this VM.
        let mut unrelated = Command::new("true").spawn().unwrap();
        kill(&client, "other", &mut unrelated).unwrap();
        assert_eq!(client.vms().unwrap().len(), 1);

        client.kill(&mut process).unwrap();
        assert!(process.try_wait().unwrap().is_some());
        assert_eq!(client.vms().unwrap(), []);
    });
}

#[test]
fn a_wrapper_without_a_vm_receives_sigterm() {
    let directory = TestDirectory::new("sdk-kill-term");
    let socket = directory.join("api");
    let ended = directory.join("ended");
    let then = format!(
        "trap 'echo >\"{}\"; exit' TERM; while :; do sleep 0.01; done",
        ended.display()
    );
    let mut command = script_with_id(&directory, &then);
    with_server(&socket, &directory.join("id"), Some, || {
        let (client, mut process) = Client::launch(&mut command, &socket).unwrap();
        client.kill(&mut process).unwrap();
        assert!(ended.exists());
    });
}

/// Another launch takes the socket between the check and the start of the new process. The process
/// waits for the socket, and then ends.
#[test]
fn the_process_of_a_concurrent_launch_is_not_returned() {
    let others = [None, Some("7".to_owned())];
    for other in others {
        let directory = TestDirectory::new("sdk-launch-other");
        let socket = directory.join("api");
        let wait = format!("until [ -S '{}' ]; do sleep 0.01; done", socket.display());
        let mut command = script_with_id(&directory, &format!("{wait}; sleep 0.3; exit 1"));
        let report = |_| other.clone();
        let launched = with_server(&socket, &directory.join("id"), report, || {
            launch(&mut command, &socket)
        });
        let error = launched.unwrap_err();
        assert!(matches!(error, LaunchError::SocketInUse { .. }), "{error}");
    }
}

#[test]
fn a_program_that_refuses_the_arguments_may_be_too_old() {
    let directory = TestDirectory::new("sdk-launch-old");
    for (code, is_explained) in [(1, false), (2, true)] {
        let mut command = script(&format!("exit {code}"));
        let error = launch(&mut command, &directory.join("api")).unwrap_err();
        assert!(matches!(error, LaunchError::Ended { .. }), "{error}");
        let text = error.to_string();
        assert_eq!(text.contains("the version of this SDK"), is_explained);
    }
}

/// The process behind a wrapper, such as sudo, would otherwise remain and serve at the socket.
#[test]
fn a_process_that_is_not_ready_can_end_by_itself() {
    let directory = TestDirectory::new("sdk-launch-end");
    let (ready, ended) = (directory.join("ready"), directory.join("ended"));
    let mut process = script(&format!(
        "trap 'echo >\"{}\"; exit' TERM; echo ready >'{}'; while :; do sleep 0.01; done",
        ended.display(),
        ready.display()
    ))
    .spawn()
    .unwrap();
    content_of(&ready);
    end(&mut process);
    assert!(ended.exists());

    let mut stubborn = script(&format!(
        "trap '' TERM; echo ready >'{}'; exec sleep 60",
        ended.display()
    ))
    .spawn()
    .unwrap();
    content_of(&ended);
    end(&mut stubborn);
}

#[test]
fn a_busy_process_uses_its_socket() {
    let directory = TestDirectory::new("sdk-launch-busy");
    let socket = directory.join("api");
    let listener = UnixListener::bind(&socket).unwrap();
    rustix::net::listen(&listener, 0).unwrap();
    let _waiting: Vec<_> = iter::from_fn(|| connect_now(&socket).ok()).collect();
    let error = launch(&mut Command::new("/nothing"), &socket).unwrap_err();
    assert!(matches!(error, LaunchError::SocketInUse { .. }), "{error}");
}

#[test]
fn a_socket_that_is_released_soon_can_be_used() {
    let directory = TestDirectory::new("sdk-launch-released");
    let socket = directory.join("api");
    let listener = UnixListener::bind(&socket).unwrap();
    let end = thread::spawn(move || {
        // The launch has found the process once.
        listener.accept().map(drop).unwrap();
    });
    let error = launch(&mut Command::new("/nothing"), &socket).unwrap_err();
    assert!(matches!(error, LaunchError::NotStarted { .. }), "{error}");
    end.join().unwrap();
}

#[test]
fn a_socket_can_begin_with_a_hyphen() {
    let mut command = Command::new("/nothing");
    let error = launch(&mut command, Path::new("-web.sock")).unwrap_err();
    assert!(matches!(error, LaunchError::NotStarted { .. }), "{error}");
    let arguments: Vec<_> = command.get_args().collect();
    assert_eq!(arguments[..2], ["serve", "--socket=-web.sock"]);
}
