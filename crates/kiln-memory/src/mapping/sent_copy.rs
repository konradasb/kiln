//! Copy-on-write copies of a mapping in another process.

use std::io;

use kiln_fork::port_channel::SendRight;

use super::{Kind, Mapping};
use crate::host::{map_copy, right_to_copy};

impl Mapping {
    /// Returns the right to a copy with the current content. Fails for shared memory.
    pub(crate) fn right_to_copy(&self) -> io::Result<SendRight> {
        if !matches!(self.kind, Kind::Private(_)) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        right_to_copy(self.start, self.mapped_length())
    }

    /// Replaces the memory by a copy that another process has sent. Forked processes inherit it.
    pub(crate) fn replace_with_copy(&self, copy: &SendRight) -> io::Result<()> {
        if !matches!(self.kind, Kind::Private(_)) {
            return Err(io::ErrorKind::Unsupported.into());
        }
        // SAFETY: the range is the mapping of this value. Callers must expect any content of it at
        // any time.
        unsafe { map_copy(self.start, self.mapped_length(), copy) }
    }
}
