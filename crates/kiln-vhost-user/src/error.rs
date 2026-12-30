//! The errors of a connection to a back end.

use std::io;

use thiserror::Error;

/// The reason why a back end cannot serve a device.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum BackEndError {
    /// No back end accepts connections at the socket.
    #[error("cannot connect to the back end: {0}")]
    Connect(#[source] io::Error),
    /// The connection has failed.
    #[error("the connection to the back end failed: {0}")]
    Connection(#[source] io::Error),
    /// The back end has closed the connection, usually because it has exited.
    #[error("the back end closed the connection")]
    Closed,
    /// The back end has not replied in time.
    #[error("the back end did not reply to {request} in time")]
    Timeout {
        /// The request.
        request: &'static str,
    },
    /// The back end has rejected a request.
    #[error("the back end rejected {request}")]
    Rejected {
        /// The request.
        request: &'static str,
    },
    /// The back end has sent an invalid message.
    #[error("the back end violated the vhost-user protocol: {problem}")]
    Protocol {
        /// The violation.
        problem: &'static str,
    },
    /// The back end lacks features.
    #[error("the back end lacks {what}")]
    Unsupported {
        /// The missing features.
        what: &'static str,
    },
    /// The back end lacks virtio features that the driver uses.
    #[error("the back end lacks the virtio features {missing:#x}, which the guest uses")]
    Features {
        /// The missing features.
        missing: u64,
    },
    /// The back end supports fewer queues than requested.
    #[error("the back end supports only {supported} queues")]
    TooFewQueues {
        /// The number of supported queues.
        supported: u64,
    },
    /// The state of the back end was not transferred. The back end can continue to serve the
    /// device.
    #[error("the state of the back end could not be transferred: {problem}")]
    StateTransfer {
        /// The reason.
        problem: &'static str,
    },
    /// A client has passed unsuitable files for a new device.
    #[error("the open files are unsuitable: {expected}")]
    Passed {
        /// The requirement.
        expected: &'static str,
    },
    /// A back end that no longer serves the device may still access the guest memory.
    #[error("an earlier back end failed, but still keeps its connection open")]
    StillRunning,
    /// The guest memory cannot be shared with the back end.
    #[error("the guest memory is private to this process")]
    PrivateMemory,
    /// The host cannot provide a thread or an event.
    #[error("the host refused a resource: {0}")]
    Host(#[source] io::Error),
}
