//! The init process of a guest that Kiln started from a container image.
//!
//! The kernel starts the agent from an initramfs, which also contains the configuration of the
//! guest. The agent prepares the guest as a container runtime prepares a container, and then starts
//! a second process of itself, the supervisor. The two processes divide the work:
//!
//! - The init process receives every process whose parent has exited, and collects its exit status.
//!   It has no other children than the supervisor, so it can wait for all processes at once.
//! - The supervisor runs the program of the image and serves the host. Its own children stay its
//!   children, so nothing else takes their exit status.
//!
//! When the supervisor exits, the init process kills all remaining processes, reports the exit code
//! to the host, unmounts the disks and powers the guest off.

pub(crate) mod clients;
mod end;
mod network;
pub(crate) mod power_button;
mod root;
pub(crate) mod supervisor;
mod system_files;

use std::fs::{self, File};
use std::io::{self, ErrorKind, Write};
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use kiln_agent_protocol::{CONFIGURATION_PATH, GuestConfiguration};
use rustix::io::Errno;
use rustix::process::{Pid, Resource, Rlimit, WaitOptions, getpid, setrlimit, wait};
use rustix::termios::{OptionalActions, tcgetattr, tcsetattr};

use crate::command::launcher::THIS_PROGRAM;

/// The limits for open files, as in current versions of Docker. Programs that need more than the
/// first number raise it up to the second.
const OPEN_FILES: Rlimit = Rlimit {
    current: Some(1024),
    maximum: Some(524_288),
};

/// Returns whether this process is the init process of a guest with a configuration.
pub(crate) fn is_this_process() -> bool {
    getpid().is_init() && Path::new(CONFIGURATION_PATH).exists()
}

/// Runs the guest until its program ends, and powers it off.
pub(crate) fn run() -> ! {
    let exit_code = match prepare() {
        Ok(supervisor) => Some(reap_until_end_of(&supervisor)),
        Err(error) => {
            eprintln!("kiln-agent: cannot start the guest: {error}");
            None
        }
    };
    end::power_off(exit_code)
}

/// Prepares the guest, and starts the supervisor.
fn prepare() -> io::Result<Child> {
    use_raw_console();
    let configuration_file = File::open(CONFIGURATION_PATH)?;
    let configuration = GuestConfiguration::read(&configuration_file)?;
    root::enter()?;
    system_files::write(&configuration)?;
    network::configure(configuration.network.as_ref())?;
    setrlimit(Resource::Nofile, OPEN_FILES)?;
    // The kernel must not select the agent if the guest runs out of memory. The programs that it
    // starts do not inherit this protection.
    fs::write("/proc/self/oom_score_adj", "-1000")?;
    start_supervisor(&configuration)
}

/// Starts the supervisor, which reads the configuration from its standard input.
fn start_supervisor(configuration: &GuestConfiguration) -> io::Result<Child> {
    let (reader, mut writer) = io::pipe()?;
    let supervisor = Command::new(THIS_PROGRAM)
        .arg(supervisor::WORD)
        .stdin(Stdio::from(reader))
        .spawn()?;
    writer.write_all(&configuration.to_bytes()?)?;
    Ok(supervisor)
}

/// Collects the exit status of all processes until the supervisor has exited, and returns its exit
/// code, which is that of the program.
fn reap_until_end_of(supervisor: &Child) -> u8 {
    let supervisor = Pid::from_child(supervisor);
    loop {
        match wait(WaitOptions::empty()) {
            Ok(Some((process, status))) if process == supervisor => {
                let status = std::process::ExitStatus::from_raw(status.as_raw());
                let signal = status.signal().map(|signal| signal.saturating_add(128));
                let code = status.code().or(signal).unwrap_or_default();
                return u8::try_from(code).unwrap_or(u8::MAX);
            }
            Ok(_) | Err(Errno::INTR) => {}
            // The supervisor is a child of this process, so this error does not occur.
            Err(_) => return u8::MAX,
        }
    }
}

/// Configures the serial console to transfer every byte of the program unchanged. A guest without a
/// console works too.
fn use_raw_console() {
    let console = io::stdout();
    if let Ok(mut modes) = tcgetattr(&console) {
        modes.make_raw();
        let _ = tcsetattr(&console, OptionalActions::Now, &modes);
    }
}

/// Ignores the error of an operation whose result already exists.
fn unless_it_exists(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() == ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

/// Adds the failed action to an error.
fn explain(action: &str, error: impl Into<io::Error>) -> io::Error {
    let error = error.into();
    io::Error::new(error.kind(), format!("cannot {action}: {error}"))
}
