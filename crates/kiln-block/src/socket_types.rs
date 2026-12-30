//! The connections that a confined VM can request.

/// The types of the sockets to which a confined VM can request connections.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SocketTypes {
    /// `SOCK_SEQPACKET`, the type of disk servers.
    Messages,
    /// Also `SOCK_STREAM`, the type of the back ends of vhost-user devices.
    MessagesAndStreams,
}
