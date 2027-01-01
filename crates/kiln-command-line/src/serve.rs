//! `kiln serve`: serves the API for one VM.
//!
//! The main thread serves the clients and processes the events of the VM. It never waits for a
//! client, and an action of the VM takes milliseconds.

use std::io::Write;
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_api::{Server, Version};

use crate::Error;
use crate::background::BackgroundVm;
use crate::control_thread::{OwnPaths, Turn, take_turns_until};
use crate::diagnostics::{limit_waits, name_vm_in_text, tell};
use crate::failure::{Failure, host_failure};
use crate::one_vm::{OneVm, Preparations};
use crate::open_file_limit::raise_open_file_limit;
use crate::parent_process::{Dependence, observe_parent};
use crate::runtime_directory::{Claim, VmDirectory};
use crate::signals::EndSignals;
use crate::version;

/// The maximum length of a launch ID. It is part of a response of the API.
const MAX_LAUNCH_ID: usize = 64;

/// The arguments of `kiln serve`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln serve --detach --name web
  kiln serve --socket vm.sock &
  curl --unix-socket vm.sock http://kiln/v1/vms --data-binary \\
    '{\"spec\": {\"boot\": {\"kernel\": \"/images/vmlinux\"}}, \"start\": true}'

With --detach, a background process waits for the VM, and the command prints the name. The VM can be
migrated from another host or created by a client of the API, and is then a background VM as if by
`kiln run --detach`. `kiln expose` makes the process available to other hosts, and `kiln rm` ends it.

With --launch-id, `launch_id` in the response to `GET /v1/version` is this ID. A program that starts
`kiln serve` can thus distinguish its own process from another one at the same socket. The ID has up
to 64 letters, digits and hyphens.

The process exits when a client deletes the VM. On SIGTERM, SIGINT or SIGHUP, it shuts the guest
down first, for at most `lifecycle.shutdown_timeout_ms`. A second signal kills the VM. With
`\"lifecycle\": {\"on_stop\": \"exit\"}` in the spec, it also exits when the VM stops, and its exit
code reports whether the VM failed. `kiln config openapi` prints the OpenAPI document of the API.")]
pub(crate) struct Serve {
    /// Path of the new Unix socket. Only the current user can connect to it.
    #[arg(long, value_name = "PATH", required_unless_present = "detach")]
    socket: Option<PathBuf>,
    /// ID that the API reports, so that the caller recognises this process.
    #[arg(long, value_name = "ID", requires = "socket", value_parser = launch_id)]
    launch_id: Option<String>,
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
            (Some(socket), _) => serve(socket, self.launch_id.clone())?,
            (None, name) => {
                let vm = BackgroundVm::wait_for(name.as_deref().unwrap_or_default())?;
                writeln!(output, "{}", vm.directory().name())?;
            }
        }
        Ok(())
    }
}

/// Parses a launch ID.
pub(crate) fn launch_id(text: &str) -> Result<String, String> {
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
    if (1..=MAX_LAUNCH_ID).contains(&text.len()) && text.bytes().all(is_allowed) {
        Ok(text.to_owned())
    } else {
        Err(format!(
            "expected up to {MAX_LAUNCH_ID} letters, digits and hyphens"
        ))
    }
}

/// Serves the API until the VM is deleted, until it has stopped if `on_stop` is `exit`, or until a
/// signal arrives.
fn serve(socket: &Path, launch_id: Option<String>) -> Result<(), Failure> {
    // A jail executes this program through a file descriptor, whose number would otherwise be the
    // name of the process. The name is only for tools such as `ps`. On macOS, it is always that of
    // the program.
    #[cfg(target_os = "linux")]
    let _ = rustix::thread::set_name(c"kiln");
    let dependence = observe_parent()?;
    raise_open_file_limit();
    limit_waits();
    name_vm_in_text();
    // This must precede the start of other threads, so that they inherit the blocked signals.
    let signals =
        EndSignals::block().map_err(|error| host_failure("to receive signals", &error))?;
    // Clients can already connect and send a request during the preparations.
    let version = Version {
        launch_id,
        ..version::of_this_process()
    };
    let mut server = Server::bind(socket, version)?;
    let preparations = Preparations::ahead();
    let reserved = Claim::inherited(socket)
        .map_err(|error| host_failure("to use the runtime directory", &error))?;
    let reserved_by_creator = directory_of_creator(socket, dependence)?;
    let own_paths = match &reserved {
        Some(claim) => claim.directory().own_paths(),
        None => OwnPaths {
            files: vec![socket.to_owned()],
            directory: None,
        },
    };
    let mut vm = OneVm::Awaited {
        own_paths,
        preparations,
        reserved,
        reserved_by_creator,
        dependence,
        cancellation: signals
            .file()
            .map_err(|error| host_failure("to receive signals", &error))?,
    };
    let turn = take_turns_until(OneVm::is_finished, &signals, Some(&mut server), &mut vm)?;
    // The sender of a signal knows the reason, and the client that deleted the VM could read it.
    if turn == Turn::Done
        && !matches!(vm, OneVm::Deleted { .. })
        && let Some(reason) = vm.conclude()?
    {
        tell(format_args!("the VM has stopped: {reason}"));
    }
    Ok(())
}

/// Returns the runtime directory of the future VM if a command such as `kiln create` waits for it.
fn directory_of_creator(
    socket: &Path,
    dependence: Option<Dependence>,
) -> Result<Option<VmDirectory>, Failure> {
    if dependence != Some(Dependence::UntilCreation) {
        return Ok(None);
    }
    let inherited = VmDirectory::with_inherited_lock(socket)
        .map_err(|error| host_failure("to use the runtime directory", &error))?;
    Ok(inherited.map(|(directory, _)| directory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_id_has_a_limited_length_and_no_special_characters() {
        let longest = "a".repeat(MAX_LAUNCH_ID);
        for id in ["7", "web-1", "0f3A", &longest] {
            assert_eq!(launch_id(id).unwrap(), id);
        }
        for id in ["", "a b", "a\n", "\u{e9}", &format!("{longest}a")] {
            launch_id(id).unwrap_err();
        }
    }
}
