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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_arguments_and_those_with_zeros_are_refused() {
        assert!(check_arguments("console=ttyS0", 13).is_ok());
        assert!(matches!(
            check_arguments("console=ttyS0", 12),
            Err(BootError::ArgumentsTooLong {
                actual: 13,
                limit: 12
            })
        ));
        // The kernel would ignore everything after the zero.
        assert!(matches!(
            check_arguments("quiet\0init=/bin/sh", 100),
            Err(BootError::ZeroInArguments)
        ));
    }
}
