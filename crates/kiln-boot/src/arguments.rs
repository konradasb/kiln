//! Validation of the kernel command line.

use crate::BootError;

/// Validates the kernel command line. `limit` is its maximum length without the terminating zero.
pub(crate) fn check_arguments(arguments: &str, limit: u32) -> Result<(), BootError> {
    let limit = usize::try_from(limit).unwrap_or(usize::MAX);
    if arguments.len() > limit {
        return Err(BootError::ArgumentsTooLong {
            actual: arguments.len(),
            limit,
        });
    }
    if arguments.contains('\0') {
        return Err(BootError::ZeroInArguments);
    }
    Ok(())
}
