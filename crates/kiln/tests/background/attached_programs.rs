//! Tests of `kiln attach` with the programs of background VMs from container images.

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Duration;
use std::{fs, thread};

use kiln_lab_files::{
    LimitedReader, earlier_releases, end_of, open_terminal, output_of, wait_until,
};
use serde_json::json;

use crate::images::{IMAGE, import};
use crate::interruptions::send;
use crate::user::{AGENT, Outcome, User};

/// A program that prints a line for each line of its input.
const ANSWER: &str = "while read line; do echo got $line; done; exit 3";

/// A program that prints lines until a file exists, and then ends.
const TICK: &str = "while ! test -e /end; do echo tick; busybox usleep 10000; done; \
    echo error >&2; exit 7";

/// Returns a user with a background VM `web` that runs a script.
fn user_with(flags: &[&str], script: &str) -> User {
    let user = User::new();
    import(&user, &json!({}));
    run(&user, flags, script);
    user
}

/// Starts the background VM.
fn run(user: &User, flags: &[&str], script: &str) {
    let how = ["run", "--detach", "--name=web"];
    user.kiln(&[&how[..], flags, &[IMAGE, "sh", "-c", script]].concat());
}

/// A running `kiln attach`.
struct Client {
    kiln: Child,
    input: ChildStdin,
    output: BufReader<LimitedReader<ChildStdout>>,
}

impl Client {
    /// Attaches to a VM with pipes.
    fn new(user: &User, name: &str) -> Self {
        let mut command = user.command(&["attach", name]);
        let command = command.stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut kiln = command.stderr(Stdio::piped()).spawn().unwrap();
        Self {
            input: kiln.stdin.take().unwrap(),
            output: BufReader::new(LimitedReader::new(kiln.stdout.take().unwrap())),
            kiln,
        }
    }

    /// Reads the next line of the output.
    fn line(&mut self) -> String {
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        line
    }

    /// Detaches with a signal, like Ctrl-C.
    fn detach(mut self) {
        send("-TERM", &self.kiln);
        let mut error = String::new();
        let mut errors = LimitedReader::new(self.kiln.stderr.take().unwrap());
        errors.read_to_string(&mut error).unwrap();
        assert_eq!(end_of(&mut self.kiln).unwrap().code(), Some(0), "{error}");
        assert!(error.starts_with("detached from the program"), "{error}");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_receives_the_output_and_the_exit_code() {
    let user = user_with(&[], TICK);
    let mut client = Client::new(&user, "web");
    assert_eq!(client.line(), "tick\n");
    // One client can be attached at a time.
    user.expect_failure(&["attach", "web"], 125, "another client is attached");
    client.detach();

    let mut client = Client::new(&user, "web");
    assert_eq!(client.line(), "tick\n");
    user.kiln(&["exec", "web", "--", "busybox", "touch", "/end"]);
    let mut rest = String::new();
    client.output.read_to_string(&mut rest).unwrap();
    assert!(!rest.contains("error"), "{rest}");
    let ended = output_of(client.kiln).unwrap();
    assert_eq!(ended.status.code(), Some(7));
    assert_eq!(ended.stderr, b"error\n");
    // The log contains the output for the clients too.
    let vm = user.wait_for_state("web", "stopped");
    assert_eq!(vm["stop"]["exit_code"], 7);
    let log = user.kiln(&["logs", "web"]);
    assert!(log.ends_with("tick\nerror\n"), "{log}");
    user.expect_failure(&["attach", "web"], 125, "kiln start web");
}

#[test]
#[ignore = "needs a lab host"]
fn the_input_stays_open_between_clients() {
    let user = user_with(&["--interactive"], ANSWER);
    for text in ["one", "two"] {
        let mut client = Client::new(&user, "web");
        writeln!(client.input, "{text}").unwrap();
        assert_eq!(client.line(), format!("got {text}\n"));
        client.detach();
    }
    // The end of the input of a client is not that of the program.
    let mut command = user.command(&["attach", "web"]);
    let mut kiln = command.stdout(Stdio::piped()).spawn().unwrap();
    thread::sleep(Duration::from_millis(500));
    assert_eq!(kiln.try_wait().unwrap(), None);
    send("-TERM", &kiln);
    end_of(&mut kiln).unwrap();
    assert_eq!(user.kiln(&["logs", "web"]), "got one\ngot two\n");
    assert_eq!(user.inspect("web")["state"], "running");
}

#[test]
#[ignore = "needs a lab host"]
fn a_program_without_input_reads_its_end() {
    let user = user_with(&[], ANSWER);
    let vm = user.wait_for_state("web", "stopped");
    assert_eq!(vm["stop"]["exit_code"], 3);
}

/// Runs `kiln attach` on a new terminal. `use_it` types and reads.
fn on_terminal(mut command: Command, use_it: impl FnOnce(&mut fs::File)) -> i32 {
    let (mut person, programs) = open_terminal().unwrap();
    let end = || Stdio::from(programs.try_clone().unwrap());
    command.stdin(end()).stdout(end()).stderr(end());
    let mut kiln = command.spawn().unwrap();
    use_it(&mut person);
    end_of(&mut kiln).unwrap().code().unwrap()
}

/// Reads from a terminal until its output contains a text.
fn read_until(person: &fs::File, text: &str) {
    let mut reader = LimitedReader::new(person);
    let mut seen = Vec::new();
    let mut byte = [0];
    while !String::from_utf8_lossy(&seen).contains(text) {
        assert_eq!(reader.read(&mut byte).unwrap(), 1);
        seen.extend(byte);
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_key_detaches_from_a_shell() {
    let user = User::new();
    import(&user, &json!({}));
    user.kiln(&["run", "--detach", "-it", "--name=web", IMAGE, "sh"]);
    let code = on_terminal(user.command(&["attach", "web"]), |person| {
        read_until(person, "press Ctrl-] to detach");
        person.write_all(b"value=kept; echo $((40 + 2))\r").unwrap();
        read_until(person, "42");
        person.write_all(&[0x1d]).unwrap();
        read_until(person, "detached from the program");
    });
    assert_eq!(code, 0);
    let code = on_terminal(user.command(&["attach", "web"]), |person| {
        read_until(person, "press Ctrl-] to detach");
        // Ctrl-C is a key of the program.
        person.write_all(b"\x03\recho $value\r").unwrap();
        read_until(person, "kept");
        person.write_all(b"exit 9\r").unwrap();
    });
    assert_eq!(code, 9);
    let vm = user.wait_for_state("web", "stopped");
    assert_eq!(vm["stop"]["exit_code"], 9);
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_can_attach_to_a_fork_and_a_restored_vm() {
    let user = user_with(&["--interactive", "--set=lifecycle.forkable=true"], ANSWER);
    let answers = |name: &str| {
        let mut client = Client::new(&user, name);
        writeln!(client.input, "{name}").unwrap();
        assert_eq!(client.line(), format!("got {name}\n"));
        client
    };
    // The connection of the client does not exist in the new VMs.
    let client = answers("web");
    let snapshot = user.directory.join("snapshot");
    let snapshot = snapshot.to_str().unwrap();
    user.kiln(&["snapshot", "create", "web", snapshot]);
    user.kiln(&["fork", "web"]);
    answers("web-1").detach();
    client.detach();
    user.kiln(&["snapshot", "restore", "--name=restored", snapshot]);
    answers("restored").detach();
}

#[test]
#[ignore = "needs a lab host"]
fn a_client_that_reads_nothing_does_not_stop_the_program() {
    // Long lines, because each line feed needs an additional byte on the console.
    let script = "while ! test -e /go; do echo tick; busybox usleep 10000; done; \
        line=$(busybox printf %0999d 0); while ! test -e /end; do echo $line; done; \
        echo DONE; busybox sleep 1000";
    let user = user_with(&[], script);
    let mut client = Client::new(&user, "web");
    assert_eq!(client.line(), "tick\n");
    user.kiln(&["exec", "web", "--", "busybox", "touch", "/go"]);
    // The next client can attach after the guest has closed the connection of the first one.
    let mut next = None;
    wait_until("the end of the first connection", || {
        let mut client = Client::new(&user, "web");
        // A refused client receives no output.
        if client.line().is_empty() {
            end_of(&mut client.kiln).unwrap();
            return false;
        }
        next = Some(client);
        true
    });
    let Client {
        kiln: mut next,
        mut output,
        input: _input,
    } = next.unwrap();
    let reader = thread::spawn(move || std::io::copy(&mut output, &mut std::io::sink()).unwrap());
    user.kiln(&["exec", "web", "--", "busybox", "touch", "/end"]);
    user.wait_for_output("web", "DONE\n");
    assert_eq!(next.try_wait().unwrap(), None);
    send("-TERM", &next);
    end_of(&mut next).unwrap();
    reader.join().unwrap();
    // The command learns of the closed connection after it has printed the output so far.
    std::io::copy(&mut client.output, &mut std::io::sink()).unwrap();
    let ended = output_of(client.kiln).unwrap();
    assert_eq!(ended.status.code(), Some(125));
    let error = String::from_utf8(ended.stderr).unwrap();
    assert!(error.contains("the program continues"), "{error}");
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_without_a_program_is_refused() {
    let user = User::new();
    user.run_script(&["run", "--detach", "--vsock=cid=3"], "web", AGENT);
    user.expect_failure(&["attach", "web"], 125, "kiln console web");
    user.expect_failure(&["attach", "absent"], 125, "KILN-E0302");
}

#[test]
#[ignore = "needs a lab host"]
fn an_older_agent_causes_a_clear_error() {
    for release in earlier_releases() {
        println!("{}", release.display());
        let user = User::new();
        import(&user, &json!({}));
        let how = ["run", "--detach", "--name=web", IMAGE, "sh", "-c", TICK];
        let mut command = user.command(&how);
        command.env("KILN_AGENT", release.join("kiln-agent"));
        let outcome = Outcome::of(command);
        assert_eq!(outcome.code, Some(0), "{outcome:?}");
        user.expect_failure(&["attach", "web"], 125, "KILN-E0909");
    }
}
