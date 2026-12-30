//! The text of a sandbox profile.
//!
//! A profile is a list of rules in a language of macOS. Apple does not document the language, but
//! the profiles of its own programs in `/System/Library/Sandbox/Profiles` use it.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::Removal;

/// The rules of every process. It can do nothing except:
///
/// - read the targets of symbolic links, which the system requires for each path that contains such
///   a link, for example `/var`;
/// - read the size of a page, which the C library requests from the kernel each time.
const MINIMUM: &str = r#"(version 1)
(deny default)
(allow file-read-metadata (vnode-type SYMLINK))
(allow sysctl-read (sysctl-name "hw.pagesize" "hw.pagesize_compat"))
"#;

/// The additional rules for the process of a VM. It restores the settings of its terminal at the
/// end. Other requests remain denied, above all the one that simulates input for the shell.
const TERMINAL: &str = r#"(allow file-ioctl
    (require-all (regex #"^/dev/tty") (ioctl-command TIOCSETA TIOCSETAW TIOCSETAF)))
"#;

/// A sandbox profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Profile(Vec<u8>);

impl Profile {
    /// Returns a profile that denies everything except the minimum.
    pub(super) fn new() -> Self {
        Self(MINIMUM.into())
    }

    /// Returns the profile for the process of a VM without files of its own.
    pub(super) fn of_vm() -> Self {
        Self([MINIMUM, TERMINAL].concat().into())
    }

    /// Returns the text.
    pub(super) fn text(&self) -> &[u8] {
        &self.0
    }

    /// Allows connections to the Unix socket at a path, which can be that of a symbolic link.
    pub(super) fn allow_connection(&mut self, socket: &Path) -> io::Result<()> {
        let socket = match fs::canonicalize(socket) {
            // The program can create its socket later.
            Err(error) if error.kind() == ErrorKind::NotFound => real_path_of_entry(socket),
            result => result,
        }?;
        self.allow("network-outbound", &socket, "");
        Ok(())
    }

    /// Allows the removal of a directory entry.
    pub(super) fn allow_removal(&mut self, removal: Removal, path: &Path) -> io::Result<()> {
        let kind = match removal {
            Removal::Files => "(require-not (vnode-type DIRECTORY))",
            Removal::Directories => "(vnode-type DIRECTORY)",
        };
        self.allow("file-write-unlink", &real_path_of_entry(path)?, kind);
        Ok(())
    }

    /// Allows an operation on the file at this path, if the file also meets `condition`.
    fn allow(&mut self, operation: &str, path: &Path, condition: &str) {
        let text = &mut self.0;
        text.extend_from_slice(b"(allow ");
        text.extend_from_slice(operation.as_bytes());
        text.extend_from_slice(b" (require-all (literal \"");
        for byte in path.as_os_str().as_bytes() {
            if matches!(byte, b'"' | b'\\') {
                text.push(b'\\');
            }
            text.push(*byte);
        }
        text.extend_from_slice(b"\") ");
        text.extend_from_slice(condition.as_bytes());
        text.extend_from_slice(b"))\n");
    }
}

/// Returns the path of a directory entry without symbolic links in its directory. The rules apply
/// only to such paths. The entry itself does not have to exist, and can be a symbolic link.
fn real_path_of_entry(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or(ErrorKind::InvalidInput)?;
    let parent = path.parent().map_or(OsStr::new(""), Path::as_os_str);
    let parent = if parent.is_empty() {
        Path::new(".")
    } else {
        Path::new(parent)
    };
    Ok(fs::canonicalize(parent)?.join(name))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use kiln_test_files::TestDirectory;

    use super::*;

    /// Returns the rules that a change adds.
    fn added(change: impl FnOnce(&mut Profile) -> io::Result<()>) -> String {
        let mut profile = Profile::new();
        change(&mut profile).unwrap();
        String::from_utf8(profile.0[MINIMUM.len()..].to_vec()).unwrap()
    }

    #[test]
    fn a_path_cannot_add_rules() {
        let directory = TestDirectory::new("profile");
        let path = directory.join("\") (allow default) \\");
        let rule = added(|profile| profile.allow_removal(Removal::Files, &path));
        assert!(
            rule.ends_with(
                "/\\\") (allow default) \\\\\") (require-not (vnode-type DIRECTORY))))\n"
            ),
            "{rule}"
        );
    }

    #[test]
    fn a_rule_has_the_real_path() {
        let directory = TestDirectory::new("links");
        let real = fs::canonicalize(&*directory).unwrap();
        fs::create_dir(directory.join("real")).unwrap();
        symlink("real", directory.join("link")).unwrap();
        let expected = real.join("real/socket");
        let expected = expected.to_str().unwrap();
        let socket = directory.join("link/socket");
        for rule in [
            added(|profile| profile.allow_connection(&socket)),
            added(|profile| profile.allow_removal(Removal::Files, &socket)),
        ] {
            assert!(
                rule.contains(&format!("(literal \"{expected}\")")),
                "{rule}"
            );
        }
        // A connection follows the link, but a removal removes it.
        let link = directory.join("link");
        let followed = added(|profile| profile.allow_connection(&link));
        assert!(followed.contains("/real\")"), "{followed}");
        let removed = added(|profile| profile.allow_removal(Removal::Files, &link));
        assert!(removed.contains("/link\")"), "{removed}");
    }

    #[test]
    fn a_missing_directory_is_an_error() {
        let directory = TestDirectory::new("missing");
        let path = directory.join("missing/socket");
        for path in [&*path, Path::new("/")] {
            assert!(Profile::new().allow_connection(path).is_err() || path == Path::new("/"));
            Profile::new()
                .allow_removal(Removal::Files, path)
                .unwrap_err();
        }
    }
}
