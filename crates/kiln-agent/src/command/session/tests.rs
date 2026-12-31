//! Tests with shell scripts as commands.

use std::os::unix::net::UnixStream;
use std::{fs, thread};

use super::*;

/// A time limit that no test reaches unless it fails.
const LIMIT: Duration = Duration::from_secs(30);

/// Starts a shell script in its own session, as the launcher does.
fn script(text: &str, role: Role) -> Session {
    let mut shell = process::Command::new("setsid");
    shell.args(["bash", "-c", text]);
    Session::of_process(shell, None, role).unwrap()
}

/// Returns the first line of the output of a command.
fn first_line(session: &mut Session) -> String {
    let output = session.streams.output.as_mut().unwrap();
    let mut line = String::new();
    while !line.ends_with('\n') {
        let mut files = [PollFd::new(&*output, PollFlags::IN)];
        let limit = Timespec::try_from(LIMIT).unwrap();
        assert_eq!(poll(&mut files, Some(&limit)), Ok(1));
        let mut byte = [0];
        output.read_exact(&mut byte).unwrap();
        line.push(byte[0].into());
    }
    line
}

#[test]
fn the_host_learns_how_a_command_ended() {
    assert_eq!(ending_of(ExitStatus::from_raw(0)), Ending::Exited(0));
    assert_eq!(ending_of(ExitStatus::from_raw(3 << 8)), Ending::Exited(3));
    assert_eq!(ending_of(ExitStatus::from_raw(9)), Ending::Signalled(9));
}

/// Ends a command whose subshell ignores SIGTERM, unlike its first process, and checks that the
/// subshell is killed. `options` precedes the script.
fn expect_the_end_of_a_subshell(options: &str) {
    let subshell = "(trap '' TERM; echo $BASHPID; while :; do sleep 0.01; done)";
    let mut session = script(&format!("{options} {subshell} & wait"), Role::Requested);
    let id = first_line(&mut session);
    let grace = Duration::from_millis(200);
    let begin = Instant::now();
    session.end(grace);
    assert!(begin.elapsed() >= grace);
    // The parent of an orphan may not wait for it.
    let status = format!("/proc/{}/stat", id.trim());
    while fs::read_to_string(&status).is_ok_and(|status| !status.contains(") Z ")) {
        assert!(begin.elapsed() < LIMIT, "the subshell is still running");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn all_processes_of_a_command_are_killed_after_the_grace_time() {
    expect_the_end_of_a_subshell("");
}

#[test]
fn background_jobs_with_their_own_process_group_are_killed_too() {
    expect_the_end_of_a_subshell("set -m;");
}

#[test]
fn the_end_does_not_wait_longer_than_the_processes() {
    let mut session = script("sleep 1000 & echo; wait", Role::Requested);
    first_line(&mut session);
    let begin = Instant::now();
    session.end(LIMIT);
    assert!(begin.elapsed() < LIMIT);
}

/// Sends these texts as the input of the program of an image, disconnects, and checks that the
/// script accepts the input.
fn expect_the_input_of_a_client_that_has_left(texts: &[&[u8]], text: &str) {
    let role = Role::Main {
        stop_signal: Signal::TERM,
        input_devices: Vec::new(),
    };
    let mut session = script(text, role);
    let (host, guest) = UnixStream::pair().unwrap();
    for text in texts {
        FromHost::Input(text.to_vec()).write(&mut &host).unwrap();
    }
    drop(host);
    let guest = File::from(OwnedFd::from(guest));
    let mut peers = Peers {
        host: Some(&guest),
        console: None,
        arrivals: None,
    };
    let gone = session.exchange(peers);
    assert!(matches!(gone, Err(ServiceError::Connection(_))), "{gone:?}");
    // The program would otherwise wait for more input if some of it is missing.
    session.end_input();
    peers.host = None;
    let ending = session.exchange(peers).unwrap();
    assert_eq!(ending, Some(Ending::Exited(0)));
}

#[test]
fn the_input_of_a_client_that_has_left_reaches_the_program() {
    let script = "read one; read two; test $one$two = 12";
    expect_the_input_of_a_client_that_has_left(&[b"1\n", b"2\n"], script);
}

#[test]
fn a_slow_program_receives_all_input_of_a_client_that_has_left() {
    // The pipe is full after the first message.
    let part = vec![b'a'; 40_000];
    let script = "sleep 0.5; test $(wc -c) = 120000";
    expect_the_input_of_a_client_that_has_left(&[part.as_slice(); 3], script);
}

#[test]
fn the_end_of_the_input_ends_a_command_with_a_terminal() {
    for text in ["", "one line\n", "an incomplete line"] {
        let size = TerminalSize {
            rows: 24,
            columns: 80,
        };
        // The time limit ends a command that still waits for input.
        let mut shell = process::Command::new("setsid");
        shell.args(["timeout", "10", "cat"]);
        let session = Session::of_process(shell, Some(size), Role::Requested).unwrap();
        let (host, guest) = UnixStream::pair().unwrap();
        if !text.is_empty() {
            let input = FromHost::Input(text.as_bytes().to_vec());
            input.write(&mut &host).unwrap();
        }
        FromHost::Input(Vec::new()).write(&mut &host).unwrap();
        let ending = session.serve(&File::from(OwnedFd::from(guest))).unwrap();
        assert_eq!(ending, Ending::Exited(0), "{text:?}");
    }
}
