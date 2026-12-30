//! The text of a sandbox profile.
//!
//! A profile is a list of rules in a language of macOS. Apple does not document the language, but
//! the profiles of its own programs in `/System/Library/Sandbox/Profiles` use it.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::{FileAccess, Removal};

/// The rules of every process. It can do nothing except read the size of a page, which the C
/// library requests from the kernel each time, and information about itself, such as the number of
/// its threads before a fork. The default does not cover information about other processes, or the
/// properties of devices, such as the serial number of the Mac, so other rules deny both.
const MINIMUM: &str = r#"(version 1)
(deny default)
(allow sysctl-read (sysctl-name "hw.pagesize" "hw.pagesize_compat"))
(deny process-info*)
(allow process-info* (target self))
(deny iokit-get-properties)
"#;

/// The additional rule for each process that uses paths. The system reads the target of each
/// symbolic link in a path, for example of `/var`.
const PATHS: &str = "(allow file-read-metadata (vnode-type SYMLINK))\n";

/// The additional rule for a process that receives directories from a client. The flag `O_APPEND`
/// of a directory shows that the guest may write to it, so the process must not set the flag.
const FIXED_FLAGS: &str = "(deny system-fcntl (fcntl-command F_SETFL))\n";

/// The additional rule for a file server. A guest can flush its file system, which has no request
/// for a single directory.
const SYNCHRONIZATION: &str = "(allow system-fsctl (fsctl-command FSIOC_SYNC_VOLUME))\n";

/// The additional rules for the process of a VM. It restores the settings of its terminal at the
/// end. Other requests remain denied, above all the one that simulates input for the shell.
const TERMINAL: &str = r#"(allow file-ioctl
    (require-all (regex #"^/dev/tty") (ioctl-command TIOCSETA TIOCSETAW TIOCSETAF)))
"#;

/// The additional rules for a download: TCP connections, and the service that resolves the names of
/// hosts. The C library reaches this service over a socket.
const DOWNLOADS: &str = r#"(allow network-outbound (remote tcp))
(allow network-outbound (literal "/private/var/run/mDNSResponder"))
"#;

/// The files that a path in a rule stands for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Scope {
    /// The directory entry with this path.
    Entry,
    /// The directory with this path, and everything in it and in its subdirectories.
    Directory,
}

impl Scope {
    /// Returns the name of the filter in a rule.
    fn filter(self) -> &'static str {
        match self {
            Self::Entry => "literal",
            Self::Directory => "subpath",
        }
    }
}

/// The additional rule for the process of a forkable VM, and for its file servers, which fork for
/// each child of the VM. A new process inherits the profile, and no rule permits the start of
/// another program.
const FORKS: &str = "(allow process-fork)\n";

/// A sandbox profile.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Profile(Vec<u8>);

impl Profile {
    /// Returns a profile that denies everything except the minimum, for a process that uses paths.
    pub(super) fn new() -> Self {
        Self([MINIMUM, PATHS].concat().into())
    }

    /// Returns the profile for the process of a VM without files of its own.
    pub(super) fn of_vm() -> Self {
        Self([MINIMUM, PATHS, TERMINAL].concat().into())
    }

    /// Returns the profile for the process of a VM whose devices can change.
    pub(super) fn of_vm_with_hotplug() -> Self {
        Self([MINIMUM, PATHS, TERMINAL, FIXED_FLAGS].concat().into())
    }

    /// Returns the profile for a file server without a directory. It uses only names in open
    /// directories, and no paths.
    pub(super) fn of_file_server() -> Self {
        Self([MINIMUM, SYNCHRONIZATION, FORKS].concat().into())
    }

    /// Returns a profile that denies everything except the minimum, for a process that uses only
    /// open files.
    pub(super) fn without_paths() -> Self {
        Self(MINIMUM.into())
    }

    /// Returns the profile for a process that downloads to open files.
    pub(super) fn of_download() -> Self {
        Self([MINIMUM, PATHS, DOWNLOADS].concat().into())
    }

    /// Returns the profile for the process of a VM that can be forked, and for its children. The
    /// devices of this VM may be able to change too.
    pub(super) fn of_forkable_vm() -> Self {
        Self(
            [MINIMUM, PATHS, TERMINAL, FIXED_FLAGS, FORKS]
                .concat()
                .into(),
        )
    }

    /// Returns the profile with this text.
    pub(super) fn from_text(text: Vec<u8>) -> Self {
        Self(text)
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
        self.allow("network-outbound", Scope::Entry, &socket, "");
        Ok(())
    }

    /// Allows connections to a TCP port of any host.
    pub(super) fn allow_port(&mut self, port: u16) {
        let rule = format!("(allow network-outbound (remote tcp \"*:{port}\"))\n");
        self.0.extend_from_slice(rule.as_bytes());
    }

    /// Allows the removal of a directory entry.
    pub(super) fn allow_removal(&mut self, removal: Removal, path: &Path) -> io::Result<()> {
        let kind = match removal {
            Removal::Files => "(require-not (vnode-type DIRECTORY))",
            Removal::Directories => "(vnode-type DIRECTORY)",
        };
        let path = real_path_of_entry(path)?;
        self.allow("file-write-unlink", Scope::Entry, &path, kind);
        Ok(())
    }

    /// Allows access to files. The path must not contain symbolic links.
    pub(super) fn allow_files(&mut self, access: FileAccess, path: &Path) {
        let (operations, scope) = match access {
            FileAccess::ReadOnly => ("file-read*", Scope::Directory),
            FileAccess::SingleFile => ("file-read*", Scope::Entry),
            // `file-write*` does not include the last operation, which is any change of a file that
            // has a set-user-ID or a set-group-ID bit, before or after the change.
            FileAccess::ReadWrite => (
                "file-read* file-write* file-write-setugid",
                Scope::Directory,
            ),
        };
        self.allow(operations, scope, path, "");
    }

    /// Allows operations on the files at this path that also meet `condition`.
    fn allow(&mut self, operations: &str, scope: Scope, path: &Path, condition: &str) {
        let text = &mut self.0;
        text.extend_from_slice(b"(allow ");
        text.extend_from_slice(operations.as_bytes());
        text.extend_from_slice(b" (require-all (");
        text.extend_from_slice(scope.filter().as_bytes());
        text.extend_from_slice(b" \"");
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
        String::from_utf8(profile.0[MINIMUM.len() + PATHS.len()..].to_vec()).unwrap()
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
    fn only_a_directory_gives_access_to_its_files() {
        for (access, expected) in [
            (
                FileAccess::ReadOnly,
                "(allow file-read* (require-all (subpath \"/a\\\"\") ))\n",
            ),
            (
                FileAccess::SingleFile,
                "(allow file-read* (require-all (literal \"/a\\\"\") ))\n",
            ),
            (
                FileAccess::ReadWrite,
                "(allow file-read* file-write* file-write-setugid (require-all (subpath \
                 \"/a\\\"\") ))\n",
            ),
        ] {
            let rule = added(|profile| {
                profile.allow_files(access, Path::new("/a\""));
                Ok(())
            });
            assert_eq!(rule, expected);
        }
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
