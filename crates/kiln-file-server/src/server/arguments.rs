//! The arguments of a request, which follow its header.

use std::ffi::CStr;

use rustix::io::Errno;
use zerocopy::{FromBytes, Immutable, KnownLayout};

/// The unread bytes of a request, which are untrusted.
#[derive(Clone, Copy, Debug)]
pub(super) struct Arguments<'request>(&'request [u8]);

impl<'request> Arguments<'request> {
    /// Returns the arguments in these bytes.
    pub(super) fn new(bytes: &'request [u8]) -> Self {
        Self(bytes)
    }

    /// Removes and returns a message.
    ///
    /// # Errors
    ///
    /// Fails if the request is too short.
    pub(super) fn take<T: FromBytes + Immutable + KnownLayout>(&mut self) -> Result<T, Errno> {
        let (value, rest) = T::read_from_prefix(self.0).map_err(|_| Errno::INVAL)?;
        self.0 = rest;
        Ok(value)
    }

    /// Removes and returns a string that ends with a zero byte.
    ///
    /// # Errors
    ///
    /// Fails if the arguments have no zero byte.
    pub(super) fn text(&mut self) -> Result<&'request CStr, Errno> {
        let text = CStr::from_bytes_until_nul(self.0).map_err(|_| Errno::INVAL)?;
        let size = text.to_bytes_with_nul().len();
        self.0 = self.0.get(size..).unwrap_or_default();
        Ok(text)
    }

    /// Returns the remaining bytes.
    pub(super) fn rest(self) -> &'request [u8] {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_taken_in_order() {
        let mut arguments = Arguments::new(b"\x01\0\0\0one\0two\0rest");
        assert_eq!(arguments.take::<u32>(), Ok(1));
        assert_eq!(arguments.text(), Ok(c"one"));
        assert_eq!(arguments.text(), Ok(c"two"));
        assert_eq!(arguments.text(), Err(Errno::INVAL));
        assert_eq!(arguments.take::<u64>(), Err(Errno::INVAL));
        assert_eq!(arguments.rest(), b"rest");
    }
}
