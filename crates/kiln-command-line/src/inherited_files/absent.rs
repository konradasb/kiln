//! The absence of passed files. Without `unsafe` code, only the `/proc` file system of Linux shows
//! whether the caller has passed a descriptor.

use std::collections::BTreeSet;
use std::os::fd::OwnedFd;

use kiln_error_codes::ErrorCode;

use crate::failure::Failure;

/// Checks that a command refers to no passed files.
///
/// # Errors
///
/// Fails if there is a number.
pub(crate) fn check_inherited(numbers: &BTreeSet<u32>) -> Result<(), Failure> {
    let Some(number) = numbers.first() else {
        return Ok(());
    };
    Err(Failure {
        code: ErrorCode::DescriptorNotPassed,
        detail: format!("/dev/fd/{number} cannot be used: open files of the caller require Linux"),
        fix: Some("use the path of the file".to_owned()),
    })
}

/// Returns no files.
///
/// # Errors
///
/// Fails if there is a number.
pub(crate) fn duplicates(numbers: &BTreeSet<u32>) -> Result<Vec<(u32, OwnedFd)>, Failure> {
    check_inherited(numbers)?;
    Ok(Vec::new())
}
