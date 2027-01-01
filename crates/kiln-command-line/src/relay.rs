//! `kiln relay`: connects standard input and output to the API of a VM, and passes file
//! descriptors.
//!
//! Requests for snapshots and forks include file descriptors, sent as `SCM_RIGHTS`. Some languages,
//! such as JavaScript, have no API for this. A program in such a language starts this command, and
//! speaks HTTP to its standard input and output.

use std::collections::BTreeSet;
use std::io::{self, ErrorKind, Read, Write};
use std::net::Shutdown;
use std::num::NonZero;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{str, thread};

use clap::Args;
use kiln_error_codes::ErrorCode;
use kiln_sdk::Error as ClientError;
use kiln_sdk::device_files::{connect_to_disk_server, open_vhost_user};
use kiln_spec::{DiskServerSpec, DiskSpec, NetworkSpec, VhostUserSpec, descriptor_in};
use kiln_unix_socket::{
    BlockingReader, SocketOwner, SocketPath, connect_now, listen, send_with_files,
};
use kiln_vmm::{MachineError, Tap, TapError};

use crate::Error;
use crate::failure::{Failure, host_failure};
use crate::inherited_files::duplicates;
use crate::network::{NetworksToPass, parse_card};
use crate::session_threads::start_thread;
use crate::signals::CancelSignal;

/// The size of a single read in bytes.
const PIECE_SIZE: usize = 64 << 10;

/// The time limit for the connection to a process with a full accept queue.
const TIMEOUT: Duration = Duration::from_secs(30);

/// The interval between two attempts to connect. The system cannot report free space in the queue.
const INTERVAL: Duration = Duration::from_millis(1);

/// The arguments of `kiln relay`.
#[derive(Debug, Args)]
#[command(after_help = "\
Example:
  kiln relay --socket vm.sock --pass /dev/fd/3 < request.http 3> vm.snapshot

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

With --report-ready, the command writes this line in any case, as `[]` without new networks. It does
so once all files are open and the VM has accepted the connection, and before it reads the request.
A program that waits for the line and then ends the command without writing a request knows that the
VM has received none.

The command exits when the VM closes the connection. If the descriptors were not sent, it removes
the sockets that it created.

SIGTERM cancels a request that has been sent: the command ends its direction of the connection, and
waits for the response. It can still be a success, for example after a migration that could no
longer be cancelled. A second SIGTERM ends the command.")]
pub(crate) struct Relay {
    /// Path of the API socket.
    #[arg(long, value_name = "PATH")]
    socket: PathBuf,
    /// File descriptor to pass. Can be repeated.
    #[arg(long = "pass", value_name = "FILE", value_parser = parse_source)]
    files: Vec<FileSource>,
    /// Write a line to standard output before the request is read.
    #[arg(long)]
    report_ready: bool,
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
    // The name itself can contain such a text, but the number is always the last part.
    let (name, queue_count) = match text.rsplit_once(",queues=") {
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

/// Connects to a socket, if its process has the user of the socket. The clients that start this
/// program, such as the SDK for TypeScript, cannot check all of this.
///
/// On Linux, a blocking connection to a process with a full accept queue waits without a limit.
///
/// All failures have the same code, also those without a process. Released versions of the SDK for
/// TypeScript know no other one for a failed connection.
fn connect(socket: &Path, timeout: Duration) -> Result<UnixStream, Failure> {
    let started = Instant::now();
    let attempt = || {
        let owner = SocketOwner::of(socket)?;
        let connection = loop {
            match connect_now(socket) {
                Err(error) if error.kind() != ErrorKind::WouldBlock => return Err(error),
                Err(_) if started.elapsed() >= timeout => return Err(ErrorKind::TimedOut.into()),
                Err(_) => thread::sleep(INTERVAL),
                Ok(connection) => break UnixStream::from(connection),
            }
        };
        owner.check(&connection)?;
        connection.set_nonblocking(false)?;
        Ok(connection)
    };
    attempt().map_err(|source| {
        let socket = socket.to_owned();
        Failure {
            code: ErrorCode::ProcessNotAnswering,
            ..ClientError::NotConnected { socket, source }.into()
        }
    })
}

impl Relay {
    /// Transfers data until the VM closes the connection.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let files = PassedFiles::open(&self.files)?;
        let connection = connect(&self.socket, TIMEOUT)?;
        let sender = connection.try_clone();
        let sender =
            sender.map_err(|error| host_failure("to duplicate a file descriptor", &error))?;
        if self.report_ready || !files.networks.is_empty() {
            output.write_all(&files.networks.line()?)?;
            output.flush()?;
        }
        let mut input = io::stdin();
        let mut piece = vec![0; PIECE_SIZE];
        let size = read_some(&mut input, &mut piece)?;
        let first = piece.get(..size).unwrap_or_default();
        if !first.is_empty() {
            send_first(&sender, first, &files)?;
            files.keep_sockets();
        }
        let cancellation = CancelSignal::block();
        let cancellation =
            cancellation.map_err(|error| host_failure("to receive signals", &error))?;
        let cancelled = connection.try_clone();
        let cancelled =
            cancelled.map_err(|error| host_failure("to duplicate a file descriptor", &error))?;
        // This process waits for neither thread: the input can stay open after the response, and
        // usually no signal arrives.
        start_thread("signals", move || {
            if cancellation.wait().is_ok() {
                // This fails if the VM has closed the connection.
                let _ = cancelled.shutdown(Shutdown::Write);
                // Only this thread accepts the next signal.
                loop {
                    thread::park();
                }
            }
        })?;
        start_thread("input", move || {
            // An error ends the connection, or the VM has already responded.
            let _ = io::copy(&mut input, &mut &sender);
        })?;
        let mut connection = BlockingReader(&connection);
        loop {
            let size = read_some(&mut connection, &mut piece)?;
            let received = piece.get(..size).unwrap_or_default();
            if received.is_empty() {
                return Ok(());
            }
            output.write_all(received)?;
            output.flush()?;
        }
    }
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
    use std::iter;
    use std::os::unix::net::UnixListener;

    use kiln_spec::{NetworkBackend, VhostUserType};
    use kiln_test_files::TestDirectory;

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
            (
                "tap=a,queues=4,queues=1",
                FileSource::Tap {
                    name: "a,queues=4".to_owned(),
                    queue_count: 1,
                },
            ),
            (
                "listen=/run/a,queues=4",
                FileSource::Listener("/run/a,queues=4".into()),
            ),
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
    fn a_process_with_a_full_queue_of_connections_does_not_respond() {
        let files = TestDirectory::new("full-queue");
        let socket = files.join("api");
        let has_no_process = || {
            let failure = connect(&socket, Duration::ZERO).unwrap_err();
            assert_eq!(failure.code, ErrorCode::ProcessNotAnswering);
            failure
                .fix
                .is_some_and(|fix| fix.contains("start the process"))
        };
        assert!(has_no_process());
        let listener = UnixListener::bind(&socket).unwrap();
        let waiting: Vec<_> = iter::from_fn(|| connect_now(&socket).ok()).collect();
        assert!(!has_no_process());
        drop((waiting, listener));
        assert!(has_no_process());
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
