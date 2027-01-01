//! Errors of requests.

use std::io;
use std::path::PathBuf;

use kiln_api::Problem;
use kiln_error_codes::ErrorCode;
use kiln_snapshot::{FileError, ReceiveError, StreamError};
use kiln_unix_socket::ListenError;
use kiln_vfio_files::VfioFilesError;
use thiserror::Error;

use crate::fork_files::VHOST_NET;
use crate::timed_stream::is_cancellation;

/// Error of a request.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// Kiln refused the request. The problem contains the reason and a fix.
    #[error("{}", .0.detail)]
    Problem(Box<Problem>),
    /// No process serves at the socket: the VM does not exist or is not ready yet.
    #[error("cannot connect to {}: {source}", socket.display())]
    NotConnected {
        /// The socket.
        socket: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// There is no TLS connection to `kiln expose` or a gateway on another host. The request was
    /// not sent.
    #[error("cannot connect to {address}: {source}")]
    HostNotReached {
        /// The address of the host.
        address: String,
        /// The cause, such as a host certificate of another authority.
        source: io::Error,
    },
    /// The server on another host refused the access token or the certificate of the client, with
    /// the HTTP status 401. The operation did not take place.
    #[error("the server refused the access token or the certificate of this client")]
    AccessDenied,
    /// The request needs open files, which only a client on the same host can send.
    #[error("this request sends open files, which is not possible from another host")]
    FilesNotSent,
    /// The connection ended before the response arrived. It is unknown whether the operation took
    /// place.
    #[error("the connection to Kiln ended early: {0}")]
    Interrupted(#[source] io::Error),
    /// The response did not arrive within the time limit of the client. The operation may still
    /// take place.
    #[error("the request timed out")]
    TimedOut,
    /// The request was [cancelled](crate::Client::with_cancellation).
    #[error("the request was cancelled")]
    Cancelled,
    /// The client cannot send the request, for example because a path is not valid UTF-8, or because
    /// the VM has no disk with a given ID.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// A snapshot file cannot be created or written. The incomplete snapshot is removed.
    #[error("cannot write {}: {source}", path.display())]
    SnapshotFile {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The request names a file descriptor that cannot be sent.
    #[error("cannot pass file descriptor {number}: {source}")]
    Descriptor {
        /// The number.
        number: u32,
        /// The cause.
        source: io::Error,
    },
    /// A socket for a child cannot be created.
    #[error("{0}")]
    ChildSocket(#[source] ListenError),
    /// The file of a new disk cannot be opened.
    #[error("cannot open the disk {}: {source}", path.display())]
    Disk {
        /// The path of the disk.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The disk server of a new disk does not accept the connection, or does not answer.
    #[error("cannot connect to the disk server at {}: {source}", path.display())]
    DiskServer {
        /// The path of the socket.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// An overlay for a fork or a new disk, or a merged layer, cannot be created or opened.
    #[error("cannot open the overlay {}: {source}", path.display())]
    Overlay {
        /// The path of the overlay, or the directory of a temporary one.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// A tap device cannot be opened.
    #[error("cannot open the tap device {name}: {source}")]
    Tap {
        /// The name of the device.
        name: String,
        /// The code of the error.
        code: ErrorCode,
        /// The cause.
        source: io::Error,
    },
    /// The host does not offer vhost-net to this process.
    #[error("cannot open {VHOST_NET}: {0}")]
    Vhost(#[source] io::Error),
    /// The directory of a new share cannot be opened.
    #[error("cannot open the shared directory {}: {source}", path.display())]
    Share {
        /// The path of the directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The back end of a new vhost-user device does not accept connections.
    #[error("cannot connect to the back end at {}: {source}", path.display())]
    BackEnd {
        /// The path of the socket.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The image of a new pmem device cannot be opened.
    #[error("cannot open the image {} of the pmem device: {source}", path.display())]
    Pmem {
        /// The path of the image.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// The files of a PCI device of the host cannot be opened.
    #[error(transparent)]
    HostDevice(#[from] VfioFilesError),
    /// The `kiln` program did not create the requested networks.
    #[error("cannot create the networks: {0}")]
    NetworksNotCreated(String),
    /// A snapshot from another host is incomplete or damaged. If the VM could not be saved, the log
    /// of its process has the reason.
    #[error(transparent)]
    SnapshotStream(StreamError),
    /// A stream with a snapshot or a crash dump cannot be written to the output.
    #[error("cannot write to the output: {0}")]
    SnapshotOutput(#[source] io::Error),
    /// The connection to another host ended before the crash dump was complete. If the VM could not
    /// be dumped, the log of its process has the reason.
    #[error("the crash dump is incomplete, because the connection ended early")]
    IncompleteDump,
    /// The response is invalid. The server is not Kiln, or its version is too new.
    #[error("invalid response: {0}")]
    InvalidResponse(String),
}

impl From<FileError> for Error {
    fn from(FileError { path, source }: FileError) -> Self {
        Self::SnapshotFile { path, source }
    }
}

impl From<StreamError> for Error {
    fn from(error: StreamError) -> Self {
        match error {
            StreamError::Read(error) => Self::of_connection(error),
            other => Self::SnapshotStream(other),
        }
    }
}

impl From<ReceiveError> for Error {
    fn from(error: ReceiveError) -> Self {
        match error {
            ReceiveError::Stream(error) => error.into(),
            ReceiveError::File(error) => error.into(),
        }
    }
}

impl Error {
    /// Returns the code of the error. There is none if the connection to a VM on this host failed,
    /// or if a newer Kiln sent a code that this version does not know. [`Problem::code`] has that
    /// code as text.
    #[must_use]
    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Problem(problem) => problem.code.parse().ok(),
            Self::SnapshotFile { .. } | Self::SnapshotOutput(_) | Self::IncompleteDump => {
                Some(ErrorCode::SnapshotNotWritten)
            }
            Self::SnapshotStream(StreamError::TooNew(_)) => {
                Some(ErrorCode::SnapshotFormatNotSupported)
            }
            Self::SnapshotStream(_) => Some(ErrorCode::SnapshotDamaged),
            Self::Descriptor { .. } => Some(ErrorCode::DescriptorNotPassed),
            Self::ChildSocket(_) => Some(ErrorCode::ApiSocketNotMade),
            Self::BackEnd { .. } => Some(ErrorCode::BackEndNotUsable),
            Self::Disk { source, .. } | Self::Pmem { source, .. } => Some(match source.kind() {
                io::ErrorKind::ResourceBusy => ErrorCode::DiskInUse,
                io::ErrorKind::InvalidInput => ErrorCode::NotADisk,
                io::ErrorKind::Unsupported => ErrorCode::InvalidValue,
                _ => ErrorCode::DiskNotOpened,
            }),
            Self::DiskServer { .. } => Some(ErrorCode::DiskNotServed),
            Self::Overlay { .. } => Some(ErrorCode::OverlayNotUsable),
            Self::Tap { code, .. } => Some(*code),
            Self::Vhost(_) => Some(ErrorCode::VhostNotOffered),
            Self::Share { .. } => Some(ErrorCode::ShareNotServed),
            Self::HostDevice(error) => Some(error.code()),
            Self::HostNotReached { .. } => Some(ErrorCode::HostNotReached),
            Self::AccessDenied => Some(ErrorCode::AccessDenied),
            Self::FilesNotSent => Some(ErrorCode::NotPossibleRemotely),
            _ => None,
        }
    }

    /// Converts an I/O error of a connection.
    pub(crate) fn of_connection(error: io::Error) -> Self {
        match error.kind() {
            // The kernel reports a lost connection to another host with the same kind.
            io::ErrorKind::TimedOut if error.raw_os_error().is_none() => Self::TimedOut,
            _ if is_cancellation(&error) => Self::Cancelled,
            _ => Self::Interrupted(error),
        }
    }

    /// Converts an I/O error of the output of a snapshot or a crash dump.
    pub(crate) fn of_output(error: io::Error) -> Self {
        match Self::of_connection(error) {
            Self::Interrupted(error) => Self::SnapshotOutput(error),
            limit => limit,
        }
    }
}

#[cfg(test)]
mod tests {
    use rustix::io::Errno;

    use super::*;

    #[test]
    fn a_lost_host_is_not_the_end_of_the_time_limit() {
        let lost = io::Error::from(Errno::TIMEDOUT);
        assert_eq!(lost.kind(), io::ErrorKind::TimedOut);
        let error = Error::of_connection(lost);
        assert!(matches!(error, Error::Interrupted(_)), "{error}");
        let error = Error::of_connection(io::ErrorKind::TimedOut.into());
        assert!(matches!(error, Error::TimedOut), "{error}");
    }
}
