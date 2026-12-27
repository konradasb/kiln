//! Names of directory entries from a guest.

use std::ffi::CStr;

use rustix::io::Errno;

/// The maximum length of a file name in Linux.
pub(super) const MAX_NAME: usize = 255;

/// Checks that a name refers to an entry of the directory itself. Such a name cannot lead out of
/// the shared directory.
///
/// # Errors
///
/// Fails if the name is empty, too long, `.` or `..`, or has a slash.
pub(super) fn check_name(name: &CStr) -> Result<(), Errno> {
    let name = name.to_bytes();
    if name.len() > MAX_NAME {
        return Err(Errno::NAMETOOLONG);
    }
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') {
        return Err(Errno::INVAL);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_within_a_directory_are_valid() {
        for name in [c"a", c"...", c".hidden", c"\xff"] {
            assert_eq!(check_name(name), Ok(()));
        }
        for name in [c"", c".", c"..", c"../a", c"a/b", c"/"] {
            assert_eq!(check_name(name), Err(Errno::INVAL), "{name:?}");
        }
        let long = std::ffi::CString::new(vec![b'a'; MAX_NAME + 1]).unwrap();
        assert_eq!(check_name(&long), Err(Errno::NAMETOOLONG));
    }
}
