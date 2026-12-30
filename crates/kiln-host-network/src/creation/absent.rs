//! The absence of networks that Kiln creates.

use std::io;

use crate::{GuestAddresses, HostNetwork, HostNetworkError, failed_to};

/// Fails, because network namespaces and tap devices require Linux.
pub(crate) fn make(
    _guest: GuestAddresses,
    _queue_count: usize,
) -> Result<HostNetwork, HostNetworkError> {
    Err(failed_to("create a network")(io::Error::new(
        io::ErrorKind::Unsupported,
        "networks of the host require Linux",
    )))
}
