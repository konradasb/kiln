//! The user whose process a client expects at the path of a socket.
//!
//! A client can have more rights than the process that it talks to. For example, root controls a VM
//! whose process has a user of its own, and the socket is in a directory of this user. The path
//! alone then does not determine the process. This module therefore compares the owner of the
//! socket with the user of the process, and does not follow the links of other users.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::UnixStream;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, FileType, Mode, OFlags, RawMode, fstat, openat, readlinkat, statat,
};
use rustix::io::Errno;
use rustix::process::{Uid, geteuid};

use crate::system;

/// The maximum number of symbolic links in a path, which is that of Linux.
const MAX_LINKS: u32 = 40;

/// The user that the process at a socket must have.
///
/// A socket of root or of the current user has no requirement, because no other user could have
/// created it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SocketOwner(Option<Uid>);

impl SocketOwner {
    /// Determines the user from the owner of the socket at a path.
    ///
    /// # Errors
    ///
    /// Fails if the path does not exist, or if it contains a symbolic link of a user other than
    /// root and the current one. The kind of the error is then [`ErrorKind::PermissionDenied`].
    pub fn of(path: &Path) -> io::Result<Self> {
        let current = geteuid();
        Self::with_trusted(path, |user| user.is_root() || user == current)
    }

    /// Determines the user, and follows only the links of users that are trusted.
    fn with_trusted(path: &Path, is_trusted: impl Fn(Uid) -> bool) -> io::Result<Self> {
        let owner = owner_of(path, &is_trusted)?;
        Ok(Self((!is_trusted(owner)).then_some(owner)))
    }

    /// Checks that the process at the other end of a new connection has this user.
    ///
    /// # Errors
    ///
    /// Fails with [`ErrorKind::PermissionDenied`] if the process has another user, or if the
    /// system does not know its user.
    pub fn check(self, connection: &UnixStream) -> io::Result<()> {
        let Some(expected) = self.0 else {
            return Ok(());
        };
        let actual = system::user_of_peer(connection);
        if actual == Some(expected) {
            return Ok(());
        }
        let actual = actual.map_or_else(|| "unknown".to_owned(), |user| user.to_string());
        Err(refused(format!(
            "the socket belongs to the user {expected}, but the user of the process is {actual}"
        )))
    }
}

/// Returns the owner of the file at a path. Each directory is opened relative to the previous one,
/// so a concurrent replacement of a directory by a link has no effect.
fn owner_of(path: &Path, is_trusted: &impl Fn(Uid) -> bool) -> io::Result<Uid> {
    let start = if path.is_absolute() { "/" } else { "." };
    let mut directory = open_directory(CWD, Path::new(start))?;
    let mut rest = components_of(path);
    let mut links = 0..MAX_LINKS;
    while let Some(name) = rest.pop_front() {
        let status = statat(&directory, &name, AtFlags::SYMLINK_NOFOLLOW)?;
        let owner = Uid::from_raw(status.st_uid);
        if FileType::from_raw_mode(RawMode::from(status.st_mode)) != FileType::Symlink {
            if rest.is_empty() {
                return Ok(owner);
            }
            directory = open_directory(&directory, &name)?;
            continue;
        }
        // The owner of the directory could replace the link after this check.
        let parent = Uid::from_raw(fstat(&directory)?.st_uid);
        if let Some(user) = [owner, parent].into_iter().find(|user| !is_trusted(*user)) {
            return Err(refused(format!(
                "`{}` in the path is a symbolic link that the user {user} controls",
                name.display()
            )));
        }
        links.next().ok_or(Errno::LOOP)?;
        let target = readlinkat(&directory, &name, Vec::new())?;
        let target = PathBuf::from(OsString::from_vec(target.into_bytes()));
        let mut target = components_of(&target);
        target.append(&mut rest);
        rest = target;
    }
    Err(ErrorKind::NotFound.into())
}

/// Returns the components of a path. The first one of an absolute path is the root directory.
fn components_of(path: &Path) -> VecDeque<PathBuf> {
    let components = path.components();
    let components = components.filter(|component| *component != Component::CurDir);
    components
        .map(|component| component.as_os_str().into())
        .collect()
}

/// Opens a directory only for the search of its entries.
fn open_directory(parent: impl AsFd, name: &Path) -> Result<OwnedFd, Errno> {
    let flags = system::SEARCH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    openat(parent, name, flags, Mode::empty())
}

/// Returns the error for a path or a process that another user controls.
fn refused(reason: String) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, reason)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::{env, process};

    use super::*;

    /// A directory that is removed on drop.
    struct Directory(PathBuf);

    impl Directory {
        fn new(name: &str) -> Self {
            let path = env::temp_dir().join(format!("kiln-{name}-{}", process::id()));
            fs::create_dir(&path).unwrap();
            // The path of the directory can contain links of root.
            Self(path.canonicalize().unwrap())
        }
    }

    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Returns the kind of the error for a path if only root is trusted, so that the files of this
    /// test belong to another user.
    fn refusal(path: &Path) -> Option<ErrorKind> {
        let owner = SocketOwner::with_trusted(path, |_| false);
        owner.err().map(|error| error.kind())
    }

    #[test]
    fn links_of_other_users_are_not_followed() {
        let files = Directory::new("links");
        let inner = files.0.join("inner");
        fs::create_dir(&inner).unwrap();
        let socket = inner.join("socket");
        let _listener = UnixListener::bind(&socket).unwrap();
        symlink("inner/socket", files.0.join("to-socket")).unwrap();
        symlink(&inner, files.0.join("to-directory")).unwrap();
        symlink("endless", files.0.join("endless")).unwrap();

        assert_eq!(refusal(&socket), None);
        assert_eq!(refusal(&inner.join("../inner/./socket")), None);
        for path in ["to-socket", "to-directory/socket"] {
            let path = files.0.join(path);
            assert_eq!(refusal(&path), Some(ErrorKind::PermissionDenied));
            assert_eq!(SocketOwner::of(&path).unwrap(), SocketOwner(None));
        }
        assert!(SocketOwner::of(&files.0.join("endless")).is_err());
        let missing = SocketOwner::of(&files.0.join("missing")).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn the_process_has_the_user_of_the_socket() {
        let files = Directory::new("owner");
        let socket = files.0.join("socket");
        let _listener = UnixListener::bind(&socket).unwrap();
        let connection = UnixStream::connect(&socket).unwrap();
        let own = geteuid();
        // The socket belongs to another user if none is trusted.
        let owner = SocketOwner::with_trusted(&socket, |_| false).unwrap();
        assert_eq!(owner, SocketOwner(Some(own)));
        owner.check(&connection).unwrap();
        SocketOwner(None).check(&connection).unwrap();
        let other = Uid::from_raw(own.as_raw().wrapping_add(1));
        let error = SocketOwner(Some(other)).check(&connection).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    }
}
