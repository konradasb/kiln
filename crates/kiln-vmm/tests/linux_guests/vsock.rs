//! Commands from the host in Linux over vsock.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{env, fs, process, thread};

use kiln_spec::VsockSpec;

use crate::machine::{run, spec_with_root};

/// The port at which the init of the guest accepts commands.
const COMMAND_PORT: u32 = 1024;

/// The time limit for a response of the guest. Without a limit, a test with a blocked guest would
/// not report the location.
const PATIENCE: Duration = Duration::from_secs(60);

/// Connects to a port of the guest. Returns the response with the stream.
#[track_caller]
fn connect(socket: &Path, port: u32) -> (BufReader<UnixStream>, String) {
    let mut stream = reach(socket);
    stream.set_read_timeout(Some(PATIENCE)).unwrap();
    writeln!(stream, "connect {port}").unwrap();
    let mut stream = BufReader::new(stream);
    let mut answer = String::new();
    let result = stream.read_line(&mut answer);
    assert!(
        result.is_ok(),
        "port {port} is neither open nor closed: {result:?}\n{}",
        threads()
    );
    (stream, answer)
}

/// Returns the name, the kernel stack and the system call of each thread of this process. A blocked
/// guest may wait for one of them.
fn threads() -> String {
    let threads = fs::read_dir("/proc/self/task").unwrap();
    let lines = threads.map(|thread| {
        let path = thread.unwrap().path();
        let read = |name| fs::read_to_string(path.join(name)).unwrap_or_default();
        let fields = ["comm", "wchan", "syscall"].map(read);
        fields.map(|field| field.trim().to_owned()).join(" ")
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Connects to a machine that may not exist yet.
fn reach(socket: &Path) -> UnixStream {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match UnixStream::connect(socket) {
            Ok(stream) => return stream,
            Err(error) => assert!(Instant::now() < deadline, "{error}"),
        }
        thread::sleep(Duration::from_millis(1));
    }
}

/// Runs a command in the guest. Returns the complete response.
#[track_caller]
pub(crate) fn ask(socket: &Path, command: &str) -> String {
    // The port is closed until the init listens.
    let mut stream = loop {
        match connect(socket, COMMAND_PORT) {
            (stream, answer) if answer == "connected\n" => break stream,
            (_, answer) => assert_eq!(answer, "refused port-closed\n"),
        }
        thread::sleep(Duration::from_millis(5));
    };
    let mut writer = stream.get_ref().try_clone().unwrap();
    writeln!(writer, "{command}").unwrap();
    writer.shutdown(std::net::Shutdown::Write).unwrap();
    let mut output = String::new();
    let result = stream.read_to_string(&mut output);
    assert!(
        result.is_ok(),
        "no end of `{command}` after {output:?}: {result:?}"
    );
    output
}

#[test]
#[ignore = "needs a lab host"]
fn the_host_runs_commands_in_linux() {
    let socket: PathBuf = env::temp_dir().join(format!("kiln-vsock-{}", process::id()));
    let mut spec = spec_with_root();
    spec.vsock = Some(VsockSpec {
        socket: Some(socket.clone()),
        ..Default::default()
    });

    let path = socket.clone();
    let host = thread::spawn(move || {
        let word = "0123456789".repeat(6000);
        let echoed = ask(&path, &format!("echo {word}"));
        let numbers = ask(&path, "busybox seq 1 1000000");
        let (_, refused) = connect(&path, 4242);
        ask(&path, "busybox reboot -f");
        (word, echoed, numbers, refused)
    });
    let output = run(spec, "root=/dev/vda ro init=/sbin/init");
    assert!(host.is_finished(), "the guest did not answer:\n{output}");
    let (word, echoed, numbers, refused) = host.join().unwrap();
    assert!(echoed == format!("{word}\n\nexit 0\n"), "{echoed}");
    let expected: Vec<_> = (1..=1_000_000).map(|number| number.to_string()).collect();
    let expected = expected.join("\n");
    let expected = format!("{expected}\n\nexit 0\n");
    assert!(numbers == expected, "wrong numbers");
    assert_eq!(refused, "refused port-closed\n");
    assert!(!socket.exists());
}
