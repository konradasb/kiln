//! Open files that the caller of `kiln` passes, and that a spec refers to as `/dev/fd/N`.

use std::collections::BTreeSet;
use std::os::fd::OwnedFd;
use std::{fs, io};

use kiln_error_codes::ErrorCode;
use kiln_unix_socket::duplicate_descriptor;

use crate::failure::Failure;

/// The close-on-exec flag of a descriptor, as printed in `/proc/self/fdinfo`.
const CLOSE_ON_EXECUTION: u32 = 0o2_000_000;

/// Checks that this process has inherited each of these descriptors, and has not opened one itself.
///
/// # Errors
///
/// Fails with the first descriptor that was not inherited.
pub(crate) fn check_inherited(numbers: &BTreeSet<u32>) -> Result<(), Failure> {
    for number in numbers {
        if !is_inherited(*number) {
            return Err(not_passed(*number));
        }
    }
    Ok(())
}

/// Returns duplicates of these descriptors, by their numbers.
///
/// # Errors
///
/// Fails if a descriptor was not inherited, or if the process has too many open files.
pub(crate) fn duplicates(numbers: &BTreeSet<u32>) -> Result<Vec<(u32, OwnedFd)>, Failure> {
    check_inherited(numbers)?;
    let files = numbers.iter().map(|number| {
        let file = duplicate_descriptor(*number).map_err(|_| not_passed(*number))?;
        Ok((*number, file))
    });
    files.collect()
}

/// Returns whether this process has inherited a descriptor. All files that it opens itself have the
/// close-on-exec flag.
fn is_inherited(number: u32) -> bool {
    let information = fs::read_to_string(format!("/proc/self/fdinfo/{number}"));
    information.is_ok_and(|text| flags(&text).is_ok_and(|flags| flags & CLOSE_ON_EXECUTION == 0))
}

/// Returns the flags from the kernel's description of a descriptor.
fn flags(information: &str) -> io::Result<u32> {
    let mut lines = information.lines();
    let digits = lines.find_map(|line| line.strip_prefix("flags:"));
    let flags = u32::from_str_radix(digits.unwrap_or_default().trim(), 8);
    flags.map_err(io::Error::other)
}

/// Returns the error for a descriptor that the caller did not pass.
fn not_passed(number: u32) -> Failure {
    Failure {
        code: ErrorCode::DescriptorNotPassed,
        detail: format!("file descriptor {number} was not passed to this command"),
        fix: Some(format!(
            "open the file in the shell, for example with `{number}<file`, or use a path"
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::fd::AsRawFd;

    use super::*;

    #[test]
    fn a_file_that_the_process_has_opened_is_not_inherited() {
        let file = File::open("/proc/self/fdinfo").unwrap();
        let number = u32::try_from(file.as_raw_fd()).unwrap();
        for number in [number, 999_999] {
            let failure = check_inherited(&BTreeSet::from([number])).unwrap_err();
            assert_eq!(failure.code, ErrorCode::DescriptorNotPassed);
        }
        // Every process inherits its standard error.
        assert_eq!(duplicates(&BTreeSet::from([2])).unwrap().len(), 1);
    }
}
