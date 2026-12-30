//! New networks, such as those for the children of a fork and for VMs in jails.
//!
//! The implementation of these networks is part of the `kiln` program, which this module runs. The
//! program passes the open files of the networks over a socket.

use std::io::{self, ErrorKind};
use std::num::NonZero;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::process::{Command, Stdio};
use std::thread;

use kiln_api::NewNetwork;
use kiln_spec::NetworkSpec;
use kiln_unix_socket::receive_with_files;

use crate::Error;

/// The size of a single read in bytes.
const PIECE_SIZE: usize = 16 << 10;

/// Creates networks of the backend `automatic` or `user` for a network card, for example one for
/// each child of a fork:
///
/// ```no_run
/// use std::process::Command;
///
/// use kiln_sdk::{Child, ChildNetwork, Client, ForkOptions, create_networks};
///
/// let client = Client::new("/run/web.sock");
/// let card = client.vm("web")?.spec.networks.remove(0);
/// let networks = create_networks(&mut Command::new("kiln"), &card, 2.try_into()?)?;
/// let children = networks.into_iter().enumerate().map(|(index, network)| {
///     let mut child = Child::new(format!("web-{index}"), format!("/run/web-{index}.sock"));
///     let id = card.id.clone().unwrap_or_default();
///     child.networks.insert(id, ChildNetwork::Open(network));
///     child
/// });
/// client.fork("web", children.collect(), &ForkOptions::default())?;
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// A Kiln process in a jail cannot create a network itself. Pass one with
/// [`CreateVm::with_network`](crate::CreateVm::with_network).
///
/// `command` contains the program, and this function adds the arguments. The program needs the
/// same privileges as for a VM with this network. A network exists until all of its files are
/// closed.
///
/// A `user` network publishes the [`ports`](NetworkSpec::ports) of the card. The parent of a fork
/// still uses its ports, so remove or change them for a child, and create one network at a time.
///
/// # Errors
///
/// Fails if the program cannot be started, or if it cannot create the networks. The networks
/// together can have at most [`MAX_PASSED_FILES`](crate::MAX_PASSED_FILES) files.
pub fn create_networks(
    command: &mut Command,
    card: &NetworkSpec,
    count: NonZero<u8>,
) -> Result<Vec<NewNetwork<OwnedFd>>, Error> {
    let document =
        serde_json::to_string(card).map_err(|error| Error::InvalidRequest(error.to_string()))?;
    let (near, far) = UnixStream::pair().map_err(|error| not_started(&error))?;
    command
        .args([
            "network",
            "create",
            "--count",
            &count.to_string(),
            &document,
        ])
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(far))
        .stderr(Stdio::piped());
    let process = command.spawn();
    // Without this, the command would keep the socket open, and the read would not end.
    command.stdout(Stdio::null());
    let mut process = process.map_err(|error| not_started(&error))?;
    // The program blocks if nobody reads its messages, or if nobody receives the networks.
    let (received, output) = thread::scope(|scope| {
        let thread = thread::Builder::new().spawn_scoped(scope, || receive_all(&near));
        let thread = thread.inspect_err(|_| {
            // The kill fails if the process has already ended.
            let _ = process.kill();
            let _ = process.wait();
        })?;
        let output = process.wait_with_output()?;
        let received = thread
            .join()
            .unwrap_or_else(|_| Err(ErrorKind::Other.into()));
        Ok((received, output))
    })
    .map_err(|error: io::Error| not_started(&error))?;
    if !output.status.success() {
        return Err(Error::NetworksNotCreated(message(&output.stderr)));
    }
    let (document, files) = received.map_err(Error::Interrupted)?;
    let networks: Vec<NewNetwork> = serde_json::from_slice(&document)
        .map_err(|error| Error::InvalidResponse(error.to_string()))?;
    NewNetwork::all_with_files(networks, files).map_err(Error::Problem)
}

/// Reads until the end of the connection. Returns the data and the files.
fn receive_all(connection: &UnixStream) -> io::Result<(Vec<u8>, Vec<OwnedFd>)> {
    let mut received = Vec::new();
    let mut files = Vec::new();
    let mut piece = vec![0; PIECE_SIZE];
    loop {
        match receive_with_files(connection, &mut piece, &mut files) {
            Ok(0) => return Ok((received, files)),
            Ok(size) => received.extend(piece.iter().take(size)),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

/// Returns the error for a program that does not start.
fn not_started(error: &io::Error) -> Error {
    Error::NetworksNotCreated(format!("cannot start the program: {error}"))
}

/// Returns the first error message of the program without its prefix.
fn message(output: &[u8]) -> String {
    let output = String::from_utf8_lossy(output);
    let error = output.lines().find_map(|line| line.strip_prefix("error: "));
    error.unwrap_or_else(|| output.trim()).to_owned()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::{env, process};

    use super::*;

    /// A program that prints its arguments to a file and then runs this script.
    fn program(name: &str, script: &str) -> PathBuf {
        let path = env::temp_dir().join(format!("kiln-{name}-{}", process::id()));
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[test]
    fn a_failure_of_the_program_is_reported() {
        let script = "echo 'warn: old' >&2; echo \"error: no $3 $4\" >&2; exit 1";
        let failing = program("no-networks", script);
        let card = NetworkSpec::default();
        let two = NonZero::new(2).unwrap();
        let error = create_networks(&mut Command::new(&failing), &card, two).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot create the networks: no --count 2"
        );
        fs::remove_file(failing).unwrap();
        let error = create_networks(&mut Command::new("/nothing"), &card, two).unwrap_err();
        assert!(
            error.to_string().contains("cannot start the program"),
            "{error}"
        );
    }

    #[test]
    fn a_program_can_print_many_messages() {
        let script = "head -c 200000 /dev/zero | tr '\\0' ' ' >&2; echo '[]'";
        let talkative = program("talkative-networks", script);
        let one = NonZero::new(1).unwrap();
        let card = NetworkSpec::default();
        let networks = create_networks(&mut Command::new(&talkative), &card, one);
        assert_eq!(networks.unwrap().len(), 0);
        fs::remove_file(talkative).unwrap();
    }

    #[test]
    fn a_network_without_its_files_is_an_error() {
        let script = "echo '[{\"device\":{\"fd\":0},\"mtu\":1500}]'";
        let incomplete = program("incomplete-networks", script);
        let one = NonZero::new(1).unwrap();
        let error = create_networks(&mut Command::new(&incomplete), &NetworkSpec::default(), one);
        let error = error.unwrap_err();
        assert!(matches!(error, Error::Problem(_)), "{error}");
        fs::remove_file(incomplete).unwrap();
    }
}
