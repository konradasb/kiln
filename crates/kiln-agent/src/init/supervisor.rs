//! The supervisor: the process that runs the program of the image and serves the host.
//!
//! If a client is attached, the program communicates with it. Otherwise, and after the connection
//! has ended, the output goes to the serial console. A connection ends when the client exits, and
//! also when the VM is restored from a snapshot or forked. The program continues in all cases.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io;
use std::os::fd::AsFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::thread;

use kiln_agent_protocol::{
    Command, Ending, GuestConfiguration, MainProgram, Reason, Refusal, Start, TerminalSize,
};
use rustix::net::{Shutdown, shutdown};
use rustix::process::Signal;

use super::power_button::input_devices;
use crate::accounts::Account;
use crate::command::launcher::{Launch, NOT_STARTED};
use crate::command::session::{Peer, Role, Session};
use crate::command::{DEFAULT_PATH, find_program};
use crate::server::{self, Services};
use crate::service::{self, ServiceError};

/// The first argument of the supervisor process.
pub(crate) const WORD: &str = "supervise";

/// The exit code if the program does not exist, as in a shell and in Docker.
const NOT_FOUND: u8 = 127;

/// The type of the terminal, if the client does not know it.
const USUAL_TERMINAL: &str = "xterm";

/// A client that wants to communicate with the program.
#[derive(Debug)]
pub(crate) struct Attachment {
    /// The connection.
    pub(crate) connection: File,
    /// The terminal size, or `None` for a program without a terminal.
    pub(crate) terminal: Option<TerminalSize>,
}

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
    let (sender, attachments) = channel();
    let services = Services {
        environment: guest.program.environment.clone(),
        attachments: (guest.start == Start::WhenAttached).then(|| Mutex::new(Some(sender))),
    };
    let listener = server::listen().map_err(|error| {
        let needed = "The kernel must contain the vsock driver (CONFIG_VIRTIO_VSOCKETS)";
        io::Error::new(error.kind(), format!("{error}. {needed}"))
    })?;
    thread::Builder::new()
        .name("server".to_owned())
        .spawn(move || server::serve(&listener, services))?;
    let console = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    // Without a sender, the channel is closed, and the program starts immediately.
    let attachment = attachments.recv().ok();
    let result = start(guest, attachment.as_ref())
        .and_then(|session| follow(session, attachment.as_ref(), &console));
    let exit_code = exit_code_of(&result);
    if let Err(error) = &result
        && attachment.is_none()
    {
        eprintln!("kiln-agent: {error}");
    }
    if let Some(Attachment { connection, .. }) = attachment {
        // The client may have gone, and the exit code is reported in any case.
        let _ = service::finish(&connection, result);
    }
    Ok(ExitCode::from(exit_code))
}

/// Starts the program.
fn start(
    guest: &GuestConfiguration,
    attachment: Option<&Attachment>,
) -> Result<Session, ServiceError> {
    let program = &guest.program;
    let terminal = attachment.and_then(|attachment| attachment.terminal);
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
    Session::start(
        &launch,
        Role::Main {
            stop_signal,
            input_devices: input_devices(),
        },
    )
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

/// Transfers the input and output of the program until it ends.
fn follow(
    mut session: Session,
    attachment: Option<&Attachment>,
    console: &File,
) -> Result<Ending, ServiceError> {
    if let Some(Attachment { connection, .. }) = attachment {
        match session.exchange(&Peer::Host(connection)) {
            Ok(ending) => return Ok(ending),
            // The program continues without the client. A client that has violated the protocol may
            // still wait for a message.
            Err(_) => drop(shutdown(connection, Shutdown::Both)),
        }
    }
    session.end_input();
    session.exchange(&Peer::Console(console))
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
    use super::*;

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

    #[test]
    fn an_exit_code_is_that_of_a_shell() {
        let refused = |reason| Err(ServiceError::new(reason, "no"));
        assert_eq!(exit_code_of(&Ok(Ending::Exited(3))), 3);
        assert_eq!(exit_code_of(&Ok(Ending::Signalled(9))), 137);
        assert_eq!(exit_code_of(&refused(Reason::NotFound)), 127);
        assert_eq!(exit_code_of(&refused(Reason::NotPermitted)), 126);
    }
}
