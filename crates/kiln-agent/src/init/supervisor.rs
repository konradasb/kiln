//! The supervisor: the process that runs the program of the image and serves the host.
//!
//! A program in the foreground waits for the client that starts it, and communicates only with this
//! client. Otherwise, and after the connection has ended, the output goes to the serial console.
//! Other clients can then attach to the program, one at a time, and receive a copy of the output. A
//! connection ends when the client exits, and also when the VM is restored from a snapshot or
//! forked. The program continues in all cases.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use kiln_agent_protocol::{
    Command, Ending, FromGuest, GuestConfiguration, MainProgram, ProgramInput, Reason, Refusal,
    Start, TerminalSize,
};
use rustix::net::sockopt::{Timeout, set_socket_timeout};
use rustix::net::{Shutdown, shutdown};
use rustix::process::Signal;

use super::clients::{self, Arrivals, Attachment};
use super::power_button::input_devices;
use crate::accounts::Account;
use crate::command::launcher::{Launch, NOT_STARTED};
use crate::command::session::{Peers, Role, Session};
use crate::command::{DEFAULT_PATH, find_program};
use crate::open_files;
use crate::server::{self, Services};
use crate::service::{self, ServiceError};

/// The first argument of the supervisor process.
pub(crate) const WORD: &str = "supervise";

/// The exit code if the program does not exist, as in a shell and in Docker.
const NOT_FOUND: u8 = 127;

/// The type of the terminal, if the client does not know it.
const USUAL_TERMINAL: &str = "xterm";

/// The size of a terminal before a client has attached to it.
const USUAL_SIZE: TerminalSize = TerminalSize {
    rows: 24,
    columns: 80,
};

/// The time for a client of a running program to read output, and to send the rest of a message.
/// Such a client may have been forgotten, so it must not stop the program or its supervision.
/// `kiln stop` waits longer than this by default.
const TRANSFER_TIMEOUT: Duration = Duration::from_secs(5);

/// The time for a client of a running program to close its connection after the end of the program.
/// The guest powers off afterwards.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);

/// Runs the program, and returns its exit code.
pub(crate) fn run() -> ExitCode {
    let ended = GuestConfiguration::read(io::stdin()).and_then(|guest| supervise(&guest));
    ended.unwrap_or_else(|error| {
        eprintln!("kiln-agent: {error}");
        ExitCode::from(NOT_STARTED)
    })
}

/// Serves the host, and runs the program until it ends.
fn supervise(guest: &GuestConfiguration) -> io::Result<ExitCode> {
    open_files::raise();
    let (entrance, arrivals) = clients::queue(guest.start)?;
    let services = Services {
        environment: guest.program.environment.clone(),
        clients: Some(entrance),
    };
    let listener = server::listen().map_err(|error| {
        let needed = "The kernel must contain the vsock driver (CONFIG_VIRTIO_VSOCKETS)";
        io::Error::new(error.kind(), format!("{error}. {needed}"))
    })?;
    thread::Builder::new()
        .name("server".to_owned())
        .spawn(move || server::serve(&listener, services))?;
    let console = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let (mut client, close_timeout) = match guest.start {
        Start::Immediately => (None, CLOSE_TIMEOUT),
        Start::WhenAttached => (Some(arrivals.next()?), service::CLOSE_TIMEOUT),
    };
    let result = start(guest, client.as_ref())
        .and_then(|session| follow(session, &mut client, &arrivals, &console));
    let exit_code = exit_code_of(&result);
    if let Err(error) = &result
        && client.is_none()
    {
        eprintln!("kiln-agent: {error}");
    }
    if let Some(Attachment { connection, .. }) = client {
        // The client may have gone, and the exit code is reported in any case.
        let _ = service::finish(&connection, result, close_timeout);
    }
    Ok(ExitCode::from(exit_code))
}

/// Starts the program, with the terminal of its client, or without a client as configured.
fn start(guest: &GuestConfiguration, client: Option<&Attachment>) -> Result<Session, ServiceError> {
    let program = &guest.program;
    let terminal = match client {
        Some(client) => client.terminal,
        None => (guest.input == ProgramInput::Terminal).then_some(USUAL_SIZE),
    };
    let account = Account::of_image(program.user.as_deref().unwrap_or_default())?;
    let directory = working_directory(program)?;
    let environment = environment_of(guest, &account, terminal);
    let search_path = environment.get("PATH").map_or("", String::as_str);
    let mut words = program.command.iter().cloned();
    let command = Command {
        program: words.next().unwrap_or_default(),
        arguments: words.collect(),
        terminal,
        ..Command::default()
    };
    let launch = Launch {
        path: find_program(&command.program, search_path, &directory)?,
        command: &command,
        environment: &environment,
        account: &account,
        directory: &directory,
    };
    let stop_signal = Signal::from_named_raw(program.stop_signal.into()).unwrap_or(Signal::TERM);
    let role = Role::Main {
        stop_signal,
        input_devices: input_devices(),
    };
    let mut session = Session::start(&launch, role)?;
    if client.is_none() && guest.input == ProgramInput::Closed {
        session.end_input();
    }
    Ok(session)
}

/// Returns the working directory of the program. If it does not exist, creates it, as Docker does.
fn working_directory(program: &MainProgram) -> Result<PathBuf, ServiceError> {
    let directory = Path::new("/").join(program.directory.as_deref().unwrap_or_default());
    fs::create_dir_all(&directory)
        .map_err(|error| ServiceError::refused("create the working directory", &error))?;
    Ok(directory)
}

/// Returns the environment of the program: that of the image and the user, and the variables that
/// Docker adds.
fn environment_of(
    guest: &GuestConfiguration,
    account: &Account,
    terminal: Option<TerminalSize>,
) -> BTreeMap<String, String> {
    let usual = [
        ("PATH", DEFAULT_PATH),
        ("HOME", &account.home),
        ("HOSTNAME", &guest.host_name),
    ];
    let terminal = terminal.map(|_| ("TERM", USUAL_TERMINAL));
    let usual = usual.into_iter().chain(terminal);
    let usual = usual.map(|(name, value)| (name.to_owned(), value.to_owned()));
    let mut environment: BTreeMap<_, _> = usual.collect();
    environment.extend(guest.program.environment.clone());
    environment
}

/// Transfers the input and output of the program until it ends. `client` is the attached client,
/// which can change.
fn follow(
    mut session: Session,
    client: &mut Option<Attachment>,
    arrivals: &Arrivals,
    console: &File,
) -> Result<Ending, ServiceError> {
    // The client that has started the program receives the only copy of the output.
    let mut has_console = client.is_none();
    loop {
        let peers = Peers {
            host: client.as_ref().map(|client| &client.connection),
            console: has_console.then_some(console),
            arrivals: client.is_none().then(|| arrivals.as_fd()),
        };
        match session.exchange(peers) {
            Ok(Some(ending)) => return Ok(ending),
            Ok(None) => {
                let arrived = arrivals.next();
                *client = arrived
                    .ok()
                    .filter(|client| greet(client, &session).is_ok());
            }
            // The program continues without the client.
            Err(error) => {
                let Some(Attachment { connection, .. }) = client.take() else {
                    return Err(error);
                };
                // A client that has violated the protocol may still wait for a message.
                let _ = shutdown(&connection, Shutdown::Both);
                // The next client can continue to use a terminal. A pipe in the foreground has the
                // input of this client only.
                if !has_console && !session.properties().has_terminal {
                    session.end_input();
                }
                has_console = true;
            }
        }
    }
}

/// Prepares the connection of a new client, and describes the running program to it.
fn greet(client: &Attachment, session: &Session) -> Result<(), ServiceError> {
    let connection = &client.connection;
    for direction in [Timeout::Send, Timeout::Recv] {
        set_socket_timeout(connection, direction, Some(TRANSFER_TIMEOUT)).map_err(|error| {
            ServiceError::refused("limit the time for the client", &error.into())
        })?;
    }
    if let Some(size) = client.terminal {
        session.resize(size)?;
    }
    Ok(FromGuest::Attached(session.properties()).write(&mut &*connection)?)
}

/// Returns the exit code for the result of the program.
fn exit_code_of(result: &Result<Ending, ServiceError>) -> u8 {
    match result {
        Ok(Ending::Exited(code)) => *code,
        Ok(Ending::Signalled(signal)) => signal.saturating_add(128),
        Err(ServiceError::Refused(Refusal {
            reason: Reason::NotFound,
            ..
        })) => NOT_FOUND,
        Ok(_) | Err(_) => NOT_STARTED,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process;
    use std::time::Instant;

    use kiln_agent_protocol::{AttachedProgram, FromHost};

    use super::*;
    use crate::init::clients::Entrance;

    fn guest(environment: &[(&str, &str)]) -> GuestConfiguration {
        let environment = environment.iter();
        GuestConfiguration {
            program: MainProgram {
                environment: environment
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
                ..MainProgram::default()
            },
            start: Start::Immediately,
            input: ProgramInput::Closed,
            host_name: "db".to_owned(),
            network: None,
        }
    }

    #[test]
    fn the_image_determines_the_environment() {
        let account = Account::of_image("4000000").unwrap();
        let guest = guest(&[("PATH", "/opt/bin"), ("LANG", "C")]);
        let environment = environment_of(&guest, &account, None);
        let expected = [
            ("HOME", "/"),
            ("HOSTNAME", "db"),
            ("LANG", "C"),
            ("PATH", "/opt/bin"),
        ];
        let expected = expected.map(|(name, value)| (name.to_owned(), value.to_owned()));
        assert_eq!(environment, BTreeMap::from(expected));
        let size = TerminalSize {
            rows: 24,
            columns: 80,
        };
        assert_eq!(
            environment_of(&guest, &account, Some(size))["TERM"],
            "xterm"
        );
    }

    /// Starts a shell script as the program of a guest, with an open input.
    fn program(script: &str, terminal: Option<TerminalSize>) -> Session {
        let mut shell = process::Command::new("/bin/sh");
        shell.args(["-c", script]);
        let role = Role::Main {
            stop_signal: Signal::TERM,
            input_devices: Vec::new(),
        };
        Session::of_process(shell, terminal, role).unwrap()
    }

    /// Attaches to the program as a new client, and returns the connection and the properties of
    /// the program.
    fn attach(entrance: &Entrance, size: TerminalSize) -> (UnixStream, AttachedProgram) {
        let (host, guest) = UnixStream::pair().unwrap();
        let guest = File::from(OwnedFd::from(guest));
        entrance.attach(&guest, Some(size)).unwrap();
        match FromGuest::read(&mut &host).unwrap() {
            Some(FromGuest::Attached(program)) => (host, program),
            other => panic!("{other:?}"),
        }
    }

    /// Returns the output of the program until it contains this text.
    fn output_until(mut host: &UnixStream, text: &str) -> String {
        let mut output = String::new();
        while !output.contains(text) {
            match FromGuest::read(&mut host).unwrap() {
                Some(FromGuest::Output(bytes)) => output.push_str(str::from_utf8(&bytes).unwrap()),
                other => panic!("{other:?} after {output:?}"),
            }
        }
        output
    }

    /// Skips the remaining output of the program, and returns its end.
    fn ending(mut host: &UnixStream) -> Ending {
        loop {
            match FromGuest::read(&mut host).unwrap() {
                Some(FromGuest::Output(_)) => {}
                Some(FromGuest::Ended(ending)) => return ending,
                other => panic!("{other:?}"),
            }
        }
    }

    /// Runs a program without a first client, while `clients` attaches to it, and receives its end.
    /// Returns the output on the console.
    fn with_clients(session: Session, clients: impl FnOnce(Entrance)) -> String {
        let (entrance, arrivals) = clients::queue(Start::Immediately).unwrap();
        let (mut reader, writer) = io::pipe().unwrap();
        let console = File::from(OwnedFd::from(writer));
        let supervisor = thread::spawn(move || {
            let mut client = None;
            let result = follow(session, &mut client, &arrivals, &console);
            let connection = client.unwrap().connection;
            service::finish(&connection, result, CLOSE_TIMEOUT).unwrap();
        });
        // After a panic, the drop of the entrance ends the supervisor.
        clients(entrance);
        supervisor.join().unwrap();
        let mut output = String::new();
        reader.read_to_string(&mut output).unwrap();
        output
    }

    /// The size of the terminal of the clients.
    const SIZE: TerminalSize = TerminalSize {
        rows: 50,
        columns: 132,
    };

    #[test]
    fn a_program_continues_between_its_clients() {
        let session = program("while read line; do echo got $line; done; exit 3", None);
        let console = with_clients(session, |entrance| {
            for text in ["one", "two"] {
                let (host, program) = attach(&entrance, SIZE);
                assert!(!program.has_terminal && program.accepts_input);
                let input = FromHost::Input(format!("{text}\n").into_bytes());
                input.write(&mut &host).unwrap();
                assert_eq!(output_until(&host, "\n"), format!("got {text}\n"));
            }
            let (host, _) = attach(&entrance, SIZE);
            FromHost::Input(Vec::new()).write(&mut &host).unwrap();
            assert_eq!(ending(&host), Ending::Exited(3));
        });
        assert_eq!(console, "got one\ngot two\n");
    }

    #[test]
    fn a_terminal_has_the_size_of_its_client() {
        let script = "read line; stty size; read line";
        let session = program(script, Some(USUAL_SIZE));
        let console = with_clients(session, |entrance| {
            let (host, program) = attach(&entrance, SIZE);
            assert!(program.has_terminal && program.accepts_input);
            FromHost::Input(b"\n".to_vec()).write(&mut &host).unwrap();
            output_until(&host, "50 132");
            FromHost::Input(b"\n".to_vec()).write(&mut &host).unwrap();
            assert_eq!(ending(&host), Ending::Exited(0));
        });
        assert!(console.contains("50 132"), "{console}");
    }

    #[test]
    fn a_program_without_input_reports_this() {
        let go = std::env::temp_dir().join(format!("kiln-agent-go-{}", process::id()));
        let wait = format!("while ! test -e {}; do sleep 0.01; done", go.display());
        let mut session = program(&format!("{wait}; read line; echo read $line"), None);
        session.end_input();
        let console = with_clients(session, |entrance| {
            let (host, program) = attach(&entrance, SIZE);
            assert!(!program.accepts_input);
            // Input has no effect.
            let input = FromHost::Input(b"text\n".to_vec());
            input.write(&mut &host).unwrap();
            fs::write(&go, "").unwrap();
            assert_eq!(output_until(&host, "\n"), "read\n");
            assert_eq!(ending(&host), Ending::Exited(0));
        });
        fs::remove_file(go).unwrap();
        assert_eq!(console, "read\n");
    }

    #[test]
    fn a_client_that_reads_nothing_does_not_stop_the_program() {
        let session = program("dd if=/dev/zero bs=65536 count=64 2>/dev/null", None);
        let (entrance, arrivals) = clients::queue(Start::Immediately).unwrap();
        let (host, guest) = UnixStream::pair().unwrap();
        let guest = File::from(OwnedFd::from(guest));
        entrance.attach(&guest, None).unwrap();
        drop(guest);
        let console = File::create("/dev/null").unwrap();
        let mut client = None;
        let result = follow(session, &mut client, &arrivals, &console);
        assert_eq!(result.unwrap(), Ending::Exited(0));
        assert!(client.is_none());
        drop(host);
    }

    #[test]
    fn a_client_with_an_incomplete_message_does_not_stop_the_supervisor() {
        /// The time after which the client leaves, so that the test ends in any case.
        const CLIENT_TIME: Duration = Duration::from_secs(20);

        let session = program("exit 3", None);
        let (entrance, arrivals) = clients::queue(Start::Immediately).unwrap();
        let (mut host, guest) = UnixStream::pair().unwrap();
        entrance
            .attach(&File::from(OwnedFd::from(guest)), None)
            .unwrap();
        host.write_all(&[4, 0, 0]).unwrap();
        thread::spawn(move || {
            thread::sleep(CLIENT_TIME);
            drop(host);
        });
        let console = File::create("/dev/null").unwrap();
        let begin = Instant::now();
        let result = follow(session, &mut None, &arrivals, &console);
        assert_eq!(result.unwrap(), Ending::Exited(3));
        assert!(begin.elapsed() < CLIENT_TIME, "the supervisor waits");
    }

    #[test]
    fn an_exit_code_is_that_of_a_shell() {
        let refused = |reason| Err(ServiceError::new(reason, "no"));
        assert_eq!(exit_code_of(&Ok(Ending::Exited(3))), 3);
        assert_eq!(exit_code_of(&Ok(Ending::Signalled(9))), 137);
        assert_eq!(exit_code_of(&refused(Reason::NotFound)), 127);
        assert_eq!(exit_code_of(&refused(Reason::NotPermitted)), 126);
    }
}
