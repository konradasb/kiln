//! Sockets that this program has created for other processes, and may have to remove.
//!
//! Once no process listens on a socket, another program can replace it at the same path, for
//! example to start a VM there. A cleanup must neither remove the new socket nor send it requests.

use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A socket that this program has created.
#[derive(Clone, Debug)]
pub(crate) struct CreatedSocket {
    /// The path.
    path: PathBuf,
    /// The file at the path after the creation.
    file: FileIdentity,
}

/// What distinguishes a file from a later one at the same path.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileIdentity {
    /// The file system.
    device: u64,
    /// The number of the file. Some file systems give the number of a removed file to the next one.
    inode: u64,
    /// The time of the last modification in seconds and nanoseconds. For a socket, this is the time
    /// of its creation.
    modified: (i64, i64),
}

impl FileIdentity {
    /// Returns the identity of the file at a path.
    fn of(path: &Path) -> io::Result<Self> {
        let file = fs::symlink_metadata(path)?;
        Ok(Self {
            device: file.dev(),
            inode: file.ino(),
            modified: (file.mtime(), file.mtime_nsec()),
        })
    }
}

impl CreatedSocket {
    /// Remembers the socket at a path. This program must still listen on it, so that no other
    /// program can have replaced it.
    pub(crate) fn at(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_owned(),
            file: FileIdentity::of(path)?,
        })
    }

    /// Returns the path.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// Checks that the socket is still at its path. If this is so after a connection, the
    /// connection leads to this socket.
    pub(crate) fn check(&self) -> io::Result<()> {
        if FileIdentity::of(&self.path)? == self.file {
            Ok(())
        } else {
            let reason = "another process has replaced the socket";
            Err(io::Error::new(ErrorKind::AddrInUse, reason))
        }
    }

    /// Removes the socket, unless its path is free or belongs to another one.
    pub(crate) fn remove(&self) -> io::Result<()> {
        if self.check().is_err() {
            return Ok(());
        }
        fs::remove_file(&self.path)
    }
}
