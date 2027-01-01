//! The classification of errors, in place of `src/system_calls.rs`.

use std::io;

pub(crate) fn is_temporary(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Interrupted
}
