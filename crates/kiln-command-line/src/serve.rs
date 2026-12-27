//! `kiln serve`: serves the API for one VM.
//!
//! The main thread serves the clients and processes the events of the VM. It never waits for a
//! client, and an action of the VM takes milliseconds.

use std::env;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_api::Server;
use kiln_vmm::Groundwork;
use rustix::process::{Signal, getppid, set_parent_process_death_signal};

use crate::Error;
use crate::background::{BackgroundVm, PARENT_VARIABLE};
use crate::control_thread::{OwnPaths, Turn, take_turns_until};
use crate::diagnostics::tell;
use crate::failure::{Failure, host_failure};
use crate::one_vm::OneVm;
use crate::runtime_directory::Claim;
use crate::signals::EndSignals;
use crate::version;

/// The arguments of `kiln serve`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln serve --detach --name web
  kiln serve --socket vm.sock &
  curl --unix-socket vm.sock http://kiln/v1/vms --json \\
    '{\"spec\": {\"boot\": {\"kernel\": \"/images/vmlinux\"}}, \"start\": true}'

With --detach, a background process waits for the VM, and the command prints the name. The VM can be
migrated from another host or created by a client of the API, and is then a background VM as if by
`kiln run --detach`. `kiln expose` makes the process available to other hosts, and `kiln rm` ends it.

The process exits when a client deletes the VM. On SIGTERM, SIGINT or SIGHUP, it shuts the guest
down first, for at most `lifecycle.shutdown_timeout_ms`. A second signal kills the VM. With
`\"lifecycle\": {\"on_stop\": \"exit\"}` in the spec, it also exits when the VM stops, and its exit
code reports whether the VM failed. `kiln config openapi` prints the OpenAPI document of the API.")]
pub(crate) struct Serve {
    /// Path of the new Unix socket. Only the current user can connect to it.
    #[arg(long, value_name = "PATH", required_unless_present = "detach")]
    socket: Option<PathBuf>,
    /// Wait for the VM in the background.
    #[arg(short, long, requires = "name", conflicts_with = "socket")]
    detach: bool,
    /// Name of the future VM, whatever its name on another host.
    #[arg(long, requires = "detach")]
    name: Option<String>,
}

impl Serve {
    /// Returns whether this process serves the API, and does not start another one.
    pub(crate) fn is_server(&self) -> bool {
        self.socket.is_some()
    }

    /// Serves the API in this process, or starts a background process that does.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        match (&self.socket, &self.name) {
            (Some(socket), _) => serve(socket)?,
            (None, name) => {
                let vm = BackgroundVm::wait_for(name.as_deref().unwrap_or_default())?;
                writeln!(output, "{}", vm.directory().name())?;
            }
        }
        Ok(())
    }
}

/// Requests a signal for the end of the parent process, if the parent has selected this lifetime.
fn end_with_parent() -> Result<(), Failure> {
    let Ok(parent) = env::var(PARENT_VARIABLE) else {
        return Ok(());
    };
    let requested = set_parent_process_death_signal(Some(Signal::TERM));
    requested.map_err(|error| host_failure("to observe the parent process", &error.into()))?;
    // The parent may have ended before the request.
    let current = getppid().map(|parent| parent.as_raw_nonzero().to_string());
    if current != Some(parent) {
        return Err(host_failure(
            "to observe the parent process",
            &ErrorKind::NotFound.into(),
        ));
    }
    Ok(())
}

/// Serves the API until the VM is deleted, until it has stopped if `on_stop` is `exit`, or until a
/// signal arrives.
fn serve(socket: &Path) -> Result<(), Failure> {
    // A jail executes this program through a file descriptor, whose number would otherwise be the
    // name of the process. The name is only for tools such as `ps`.
    let _ = rustix::thread::set_name(c"kiln");
    end_with_parent()?;
    // This must precede the start of other threads, so that they inherit the blocked signals.
    let signals =
        EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
    // The error is not lost: the creation of the VM fails in the same way, and reports it to the
    // client.
    let groundwork = Groundwork::ahead()
        .map(Box::new)
        .inspect_err(|error| log::warn!("cannot create resources in advance: {error}"))
        .ok();
    let mut server = Server::bind(socket, version::of_this_process())?;
    let reserved = Claim::inherited(socket)
        .map_err(|error| host_failure("to use the runtime directory", &error))?;
    let own_paths = match &reserved {
        Some(claim) => claim.directory().own_paths(),
        None => OwnPaths {
            files: vec![socket.to_owned()],
            directory: None,
        },
    };
    let mut vm = OneVm::Awaited {
        own_paths,
        groundwork,
        reserved,
    };
    let turn = take_turns_until(OneVm::is_finished, &signals, Some(&mut server), &mut vm)?;
    // After a signal, the reason is known to the sender.
    if turn == Turn::Done
        && let Some(reason) = vm.conclude()?
    {
        tell(format_args!("the VM has stopped: {reason}"));
    }
    Ok(())
}
