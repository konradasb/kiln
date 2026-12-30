//! The absence of jails. A jail consists of namespaces and a control group, which only Linux has.

use std::convert::Infallible;
use std::ffi::CString;
use std::io::{Error, ErrorKind};

use crate::{Jail, JailError};

/// Fails, because jails require Linux.
pub(crate) fn execute(
    _jail: &Jail,
    _arguments: &[CString],
    _environment: &[CString],
) -> Result<Infallible, JailError> {
    Err(JailError::Privileges {
        action: "create a jail",
        source: Error::new(ErrorKind::Unsupported, "jails require Linux"),
    })
}
