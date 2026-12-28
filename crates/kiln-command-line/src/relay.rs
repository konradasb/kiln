//! `kiln relay`: connects standard input and output to the API of a VM, and passes file
//! descriptors.
//!
//! Requests for snapshots and forks include file descriptors, sent as `SCM_RIGHTS`. Some languages,
//! such as JavaScript, have no API for this. A program in such a language starts this command, and
//! speaks HTTP to its standard input and output.
//!
//! A `kiln` on another host uses this command as well, over SSH (`kiln-ssh-hosts`). It needs to
//! know when the connection exists, because `ssh` and the shell can fail before that. The command
//! must also end with the SSH connection, even if the VM sends nothing.

use std::collections::BTreeSet;
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::num::NonZero;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use clap::Args;
use kiln_sdk::Error as ClientError;
use kiln_sdk::device_files::{connect_to_disk_server, open_vhost_user};
use kiln_spec::{DiskServerSpec, DiskSpec, NetworkSpec, VhostUserSpec, descriptor_in};
use kiln_ssh_hosts::RELAY_READY;
use kiln_unix_socket::{SocketPath, listen, send_with_files};
use kiln_vmm::{MachineError, Tap, TapError};
use rustix::event::{PollFd, PollFlags};

use crate::Error;
use crate::background::BackgroundVm;
use crate::failure::{Failure, host_failure};
use crate::inherited_files::duplicates;
use crate::network::{NetworksToPass, parse_card};
use crate::session_threads::start_thread;
use crate::signals::wait;

/// The size of a single read in bytes.
const PIECE_SIZE: usize = 64 << 10;

/// The time after the end of the input for which the VM can remain silent, with `--announce`. A
/// server in the guest may need long for its response. But if the client was killed, SSH can leave
/// the output open, and only the end of the input shows it.
const SILENCE_LIMIT: Duration = Duration::from_secs(600);

/// The interval of checks whether the input has ended.
const CHECK_INTERVAL: Duration = Duration::from_secs(10);

/// The arguments of `kiln relay`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln relay --socket vm.sock --pass /dev/fd/3 < request.http 3> vm.snapshot
  ssh root@10.0.0.2 kiln relay --announce web

This command is for programs in languages that cannot pass file descriptors over a Unix socket. The
program writes an HTTP request to standard input, and reads the response from standard output. The
descriptors are sent with the first bytes, in the order of the flags, so the request refers to the
first one as `{\"fd\": 0}`.

Each FILE is one of:
  /dev/fd/N          a file descriptor inherited from the caller
  listen=PATH        a new listening Unix socket at this path, for example for the child of a fork
  tap=NAME           a tap device, by name
  network=CARD       a new network for a network card, which is JSON as in the spec of a VM
  served=DISK        the disk server of a disk, which is JSON as in the spec of a VM
  vhost-user=DEVICE  the back end of a vhost-user device, which is JSON as in the spec of a VM

With `tap=NAME,queues=N`, the flag opens a tap device with the flag `multi_queue`, and passes N
descriptors: one for each queue.

With `network=CARD`, the flag creates a network of the backend `automatic` or `user`. It passes the
descriptors of the device, of its other queues and of the owner of the packet rules, in this order;
a `user` network has only the first one. Before the response, the command writes one line with a JSON
array to standard output, which has a `NewNetwork` document of the API for each new network.

With `served=DISK`, the flag connects to the disk server, waits for its answer, and passes two
descriptors for a request to add the disk: `image` and `server_directory`.

With `vhost-user=DEVICE`, the flag connects to the back end, and passes two descriptors for a request
to add the device: `connection` and `directory`.

With --announce, the command first writes the line `kiln-relay ready` to standard output, once it is
connected to the VM. It passes the end of its input on to the VM. `kiln` on another host uses this
for the VMs of the hosts in `kiln host ls`.

The command exits when the VM closes the connection, or when nobody can read its output. If the descriptors were not sent, it removes
the sockets that it created.")]
pub(crate) struct Relay {
    /// Name of the VM, a unique prefix of it, or the name of a process of `kiln serve --detach`.
    #[arg(value_name = "VM", required_unless_present = "socket")]
    name: Option<String>,
    /// Path of the API socket, instead of a VM name.
    #[arg(long, value_name = "PATH", conflicts_with = "name")]
    socket: Option<PathBuf>,
    /// Write a line to standard output once the connection exists.
    #[arg(long)]
    announce: bool,
    /// File descriptor to pass. Can be repeated.
    #[arg(long = "pass", value_name = "FILE", value_parser = parse_source)]
    files: Vec<FileSource>,
}

/// The source of a file descriptor.
#[derive(Clone, Debug, Eq, PartialEq)]
enum FileSource {
    /// An inherited descriptor with this number.
    Inherited(u32),
    /// A new socket that listens at this path.
    Listener(PathBuf),
    /// A tap device.
    Tap {
        /// Its name.
        name: String,
        /// The number of queues, each of which has a descriptor.
        queue_count: usize,
    },
    /// A new network for a network card.
    Network(Box<NetworkSpec>),
    /// The disk server of a disk.
    DiskServer {
        /// The path of its socket.
        socket: PathBuf,
        /// The settings of the disk for the server.
        server: DiskServerSpec,
    },
    /// The back end of a vhost-user device.
    BackEnd(VhostUserSpec),
}

/// Parses the value of `--pass`.
fn parse_source(text: &str) -> Result<FileSource, String> {
    if let Some(number) = descriptor_in(Path::new(text)) {
        return Ok(FileSource::Inherited(number));
    }
    match text.split_once('=') {
        Some(("listen", path)) if !path.is_empty() => Ok(FileSource::Listener(path.into())),
        Some(("tap", device)) if !device.is_empty() => parse_tap(device),
        Some(("network", card)) => parse_card(card).map(FileSource::Network),
        Some(("served", disk)) => parse_served_disk(disk),
        Some(("vhost-user", device)) => {
            let device = serde_json::from_str(device).map_err(|error| error.to_string())?;
            Ok(FileSource::BackEnd(device))
        }
        _ => Err(
            "expected /dev/fd/N, listen=PATH, tap=NAME, network=CARD, served=DISK or \
             vhost-user=DEVICE"
                .to_owned(),
        ),
    }
}

/// Parses the name of a tap device, with an optional number of queues.
fn parse_tap(text: &str) -> Result<FileSource, String> {
    let (name, queue_count) = match text.split_once(",queues=") {
        Some((name, count)) => {
            let count = count.parse::<NonZero<u8>>();
            let count = count.map_err(|_| "expected a number of queues from 1 to 255")?;
            (name, usize::from(count.get()))
        }
        None => (text, 1),
    };
    Ok(FileSource::Tap {
        name: name.to_owned(),
        queue_count,
    })
}

/// Parses a disk with a disk server.
fn parse_served_disk(text: &str) -> Result<FileSource, String> {
    let disk: DiskSpec = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let server = disk.server.ok_or("the disk has no `server`")?;
    Ok(FileSource::DiskServer {
        socket: disk.path,
        server,
    })
}

/// The files to pass, and the paths of new sockets, which are removed on drop.
#[derive(Debug, Default)]
struct PassedFiles {
    /// The files, in the order of the flags.
    files: Vec<OwnedFd>,
    /// The paths of the new sockets.
    sockets: Vec<SocketPath>,
    /// The new networks.
    networks: NetworksToPass,
}

impl PassedFiles {
    /// Opens all files.
    fn open(sources: &[FileSource]) -> Result<Self, Failure> {
        let mut opened = Self::default();
        for source in sources {
            match source {
                FileSource::Inherited(number) => {
                    let files = duplicates(&BTreeSet::from([*number]))?;
                    opened.files.extend(files.into_iter().map(|(_, file)| file));
                }
                FileSource::Listener(path) => {
                    let (listener, path) = listen(path)?;
                    opened.files.push(listener.into());
                    opened.sockets.push(path);
                }
                FileSource::Tap { name, queue_count } => {
                    let tap = Tap::open(name, *queue_count);
                    let (first, others) =
                        tap.map_err(|error| tap_failure(name, error))?.into_files();
                    opened.files.push(first);
                    opened.files.extend(others);
                }
                FileSource::Network(card) => {
                    opened.networks.create(card, &mut opened.files)?;
                }
                FileSource::DiskServer { socket, server } => {
                    let files = connect_to_disk_server(socket, server)?;
                    opened.files.extend([files.connection, files.directory]);
                }
                FileSource::BackEnd(device) => {
                    let files = open_vhost_user(device.clone())?;
                    opened.files.extend([files.connection, files.directory]);
                }
            }
        }
        Ok(opened)
    }

    /// Keeps the sockets.
    fn keep_sockets(self) {
        self.sockets.into_iter().for_each(SocketPath::keep);
    }
}

impl Relay {
    /// Transfers data until the VM closes the connection.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let files = PassedFiles::open(&self.files)?;
        let mut connection = self.connect()?;
        let sender = connection.try_clone();
        let sender =
            sender.map_err(|error| host_failure("to duplicate a file descriptor", &error))?;
        if self.announce {
            writeln!(output, "{RELAY_READY}")?;
        }
        if !files.networks.is_empty() {
            output.write_all(&files.networks.line()?)?;
        }
        output.flush()?;
        let mut input = io::stdin();
        let mut piece = vec![0; PIECE_SIZE];
        if !has_request(&input, &connection)? {
            return Ok(());
        }
        let size = read_some(&mut input, &mut piece)?;
        let first = piece.get(..size).unwrap_or_default();
        if !first.is_empty() {
            send_first(&sender, first, &files)?;
            files.keep_sockets();
        }
        // The input can stay open after the response, so this process does not wait for the thread.
        let end_of_input = self.forward_input(input, sender)?;
        let mut last_output = Instant::now();
        loop {
            match next_event(&connection, CHECK_INTERVAL)? {
                RelayEvent::ReaderGone => break,
                RelayEvent::Silence => {
                    let has_input = end_of_input.try_recv() == Err(TryRecvError::Empty);
                    if self.announce && !has_input && last_output.elapsed() > SILENCE_LIMIT {
                        break;
                    }
                    continue;
                }
                RelayEvent::Data => {}
            }
            let size = read_some(&mut connection, &mut piece)?;
            let received = piece.get(..size).unwrap_or_default();
            if received.is_empty() {
                break;
            }
            output.write_all(received)?;
            output.flush()?;
            last_output = Instant::now();
        }
        Ok(())
    }

    /// Connects to the API.
    fn connect(&self) -> Result<UnixStream, Failure> {
        let vm = self.name.as_deref().map(BackgroundVm::named).transpose()?;
        let of_vm = vm.as_ref().map(|vm| vm.directory().api_socket());
        let socket = self.socket.clone().or(of_vm).unwrap_or_default();
        UnixStream::connect(&socket).map_err(|source| {
            let error = ClientError::NotConnected { socket, source };
            match &vm {
                Some(vm) => vm.client().failure(error),
                None => error.into(),
            }
        })
    }

    /// Starts to send the rest of the input to the VM. The returned channel closes at its end.
    fn forward_input(
        &self,
        mut input: io::Stdin,
        connection: UnixStream,
    ) -> Result<Receiver<()>, Failure> {
        let (open, end) = channel();
        // Other callers may expect the response to a request at whose end their input also ends.
        let passes_end = self.announce;
        start_thread("input", move || {
            // An error of either side ends the transfer like the end of the input.
            let _ = io::copy(&mut input, &mut &connection);
            if passes_end {
                let _ = connection.shutdown(Shutdown::Write);
            }
            drop(open);
        })?;
        Ok(end)
    }
}

/// An event during the transfer to standard output.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RelayEvent {
    /// The VM has sent data, or has closed the connection.
    Data,
    /// Nobody can read the output of this process any more.
    ReaderGone,
    /// Nothing has happened for some time.
    Silence,
}

/// Waits for the first input. Returns false if the caller or the VM has ended before.
fn has_request(input: &io::Stdin, connection: &UnixStream) -> Result<bool, Failure> {
    let output = io::stdout();
    loop {
        // Without a requested event, only the end of the other side is reported.
        let mut files = [
            PollFd::new(&output, PollFlags::empty()),
            PollFd::new(connection, PollFlags::empty()),
            PollFd::new(input, PollFlags::IN),
        ];
        wait(&mut files, None)?;
        let events = files.map(|file| !file.revents().is_empty());
        // A signal can also end the wait.
        if let [has_no_reader, has_no_vm, has_input] = events
            && (has_no_reader || has_no_vm || has_input)
        {
            return Ok(has_input && !has_no_reader);
        }
    }
}

/// Returns the next event, at the latest after the timeout.
fn next_event(connection: &UnixStream, timeout: Duration) -> Result<RelayEvent, Failure> {
    let output = io::stdout();
    // Without a requested event, only the end of the reader is reported.
    let mut files = [
        PollFd::new(&output, PollFlags::empty()),
        PollFd::new(connection, PollFlags::IN),
    ];
    wait(&mut files, Some(timeout))?;
    let [has_no_reader, has_data] = files.map(|file| !file.revents().is_empty());
    Ok(match (has_no_reader, has_data) {
        (true, _) => RelayEvent::ReaderGone,
        (false, true) => RelayEvent::Data,
        (false, false) => RelayEvent::Silence,
    })
}

/// Sends the first bytes with the files.
fn send_first(mut connection: &UnixStream, bytes: &[u8], files: &PassedFiles) -> Result<(), Error> {
    let descriptors: Vec<_> = files.files.iter().map(AsFd::as_fd).collect();
    let sent = send_with_files(connection, bytes, &descriptors).map_err(interrupted)?;
    let rest = bytes.get(sent..).unwrap_or_default();
    Ok(connection.write_all(rest).map_err(interrupted)?)
}

/// Reads the available data, or waits for more. Returns 0 at the end.
fn read_some(source: &mut impl Read, piece: &mut [u8]) -> Result<usize, Failure> {
    loop {
        match source.read(piece) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            result => return result.map_err(interrupted),
        }
    }
}

/// Returns the failure for a tap device.
fn tap_failure(name: &str, source: TapError) -> Failure {
    let detail = source.to_string();
    let id = name.to_owned();
    Failure {
        detail,
        ..MachineError::Network { id, source }.into()
    }
}

/// Returns the failure for a connection that ended early.
fn interrupted(error: io::Error) -> Failure {
    ClientError::Interrupted(error).into()
}

#[cfg(test)]
mod tests {
    use kiln_error_codes::ErrorCode;
    use kiln_spec::{NetworkBackend, VhostUserType};

    use super::*;

    #[test]
    fn inherited_and_new_files_are_passed() {
        let tap = |queue_count| FileSource::Tap {
            name: "tap0".to_owned(),
            queue_count,
        };
        let user = Box::new(NetworkSpec {
            backend: NetworkBackend::User,
            ..NetworkSpec::default()
        });
        let sources = [
            ("/dev/fd/3", FileSource::Inherited(3)),
            (
                "listen=/run/a.sock",
                FileSource::Listener("/run/a.sock".into()),
            ),
            ("tap=tap0", tap(1)),
            ("tap=tap0,queues=4", tap(4)),
            (r#"network={"backend": "user"}"#, FileSource::Network(user)),
            (
                r#"served={"path": "/run/disks.sock", "server": {"image": "web"}}"#,
                FileSource::DiskServer {
                    socket: "/run/disks.sock".into(),
                    server: DiskServerSpec::new("web"),
                },
            ),
            (
                r#"vhost-user={"type": "block", "socket": "/run/disk.sock"}"#,
                FileSource::BackEnd(VhostUserSpec::new(VhostUserType::Block, "/run/disk.sock")),
            ),
        ];
        for (text, source) in sources {
            assert_eq!(parse_source(text), Ok(source));
        }
        for wrong in [
            "",
            "/tmp/file",
            "/dev/fd/x",
            "listen=",
            "tap=",
            "tap=tap0,queues=0",
            "network={}",
            r#"served={"path": "/run/disks.sock"}"#,
            r#"vhost-user={"type": "block"}"#,
            "open=/tmp/file",
        ] {
            parse_source(wrong).unwrap_err();
        }
    }

    #[test]
    fn an_unused_socket_is_removed() {
        let path = std::env::temp_dir().join(format!("kiln-relay-{}", std::process::id()));
        let sources = [
            FileSource::Listener(path.clone()),
            FileSource::Inherited(999_999),
        ];
        let failure = PassedFiles::open(&sources).unwrap_err();
        assert_eq!(failure.code, ErrorCode::DescriptorNotPassed);
        assert!(!path.exists());
        PassedFiles::open(&sources[..1]).unwrap().keep_sockets();
        assert!(path.exists());
        std::fs::remove_file(path).unwrap();
    }
}
