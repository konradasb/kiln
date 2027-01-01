//! The receiver, which creates files and directories, and validates each name.
//!
//! The receiver opens each directory of a path separately, and never follows a symbolic link. The
//! sender can therefore not create a link and then write a file through it.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};

use kiln_agent_protocol::{Entry, EntryKind};
use kiln_units::ByteSize;
use rustix::fs::{AtFlags, CWD, Mode, OFlags, mkdirat, openat, symlinkat, unlinkat};
use rustix::io::Errno;
use rustix::process::geteuid;

use crate::CopyError;
use crate::closing::close;
use crate::named_directory::{self, Obstacle};

/// The flags for opening a directory in a path.
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// The size that each entry in a copied directory counts towards the maximum size. It is the block
/// size of common filesystems. Without it, a sender could create an unlimited number of empty
/// files.
const ENTRY_SIZE: ByteSize = ByteSize::from_kib(4);

/// The destination of a copy.
#[derive(Debug)]
pub struct Destination {
    /// The directory that contains the copy.
    parent: OwnedFd,
    /// The path of this directory, for error messages.
    parent_path: PathBuf,
    /// The name of the copy.
    name: OsString,
    /// The file that receives the next content.
    file: Option<(File, PathBuf)>,
    /// Whether the sender has sent the copy, or its first directory.
    has_started: bool,
    /// The limit for the data from the sender.
    limit: Option<SizeLimit>,
}

/// A limit for the data from the sender.
#[derive(Clone, Copy, Debug)]
struct SizeLimit {
    /// The maximum size of the copy.
    max_size: ByteSize,
    /// The size that the sender may still send.
    remaining: ByteSize,
}

impl Destination {
    /// Prepares a copy to a path. If the path is an existing directory, the copy is created in it
    /// with the name `name`, as with `cp`. An empty name means that the path is that of the copy
    /// itself.
    ///
    /// # Errors
    ///
    /// Fails if the parent directory does not exist, the name is invalid, or the name is empty and
    /// the path is a directory.
    pub fn new(path: &Path, name: &str) -> Result<Self, CopyError> {
        let (parent, name) = if path.is_dir() {
            if name.is_empty() {
                return Err(CopyError::IsDirectory(path.to_owned()));
            }
            check_name(name)?;
            (path, OsStr::new(name))
        } else {
            split(path)?
        };
        let directory = openat(CWD, parent, DIRECTORY, Mode::empty());
        let directory = directory.map_err(refused("open", parent))?;
        Ok(Self::within(directory, parent, name))
    }

    /// Does the same for a receiver whose rights other users of the system must not gain. `path`
    /// can lead through a symbolic link of another user only to a directory of this user. Links of
    /// root and of the user of this process are followed.
    ///
    /// # Errors
    ///
    /// Fails like [`new`](Self::new), and if the path leads through any other link.
    pub fn through_trusted_links(path: &Path, name: &str) -> Result<Self, CopyError> {
        Self::through_links_of(&[0, geteuid().as_raw()], path, name)
    }

    /// Does the same with these trusted users.
    pub(crate) fn through_links_of(
        trusted_users: &[u32],
        path: &Path,
        name: &str,
    ) -> Result<Self, CopyError> {
        match named_directory::open(path, trusted_users) {
            Ok(directory) => {
                if name.is_empty() {
                    return Err(CopyError::IsDirectory(path.to_owned()));
                }
                check_name(name)?;
                return Ok(Self::within(directory, path, OsStr::new(name)));
            }
            Err(Obstacle::ForeignLink(link)) => return Err(foreign_link(path, link)),
            // The path is that of the copy itself.
            Err(Obstacle::System(_)) => {}
        }
        let (parent, name) = split(path)?;
        match named_directory::open(parent, trusted_users) {
            Ok(directory) => Ok(Self::within(directory, parent, name)),
            Err(Obstacle::ForeignLink(link)) => Err(foreign_link(path, link)),
            Err(Obstacle::System(error)) => Err(refused("open", parent)(error)),
        }
    }

    /// Returns a destination with this name in an open directory.
    fn within(parent: OwnedFd, parent_path: &Path, name: &OsStr) -> Self {
        Self {
            parent,
            parent_path: parent_path.to_owned(),
            name: name.to_owned(),
            file: None,
            has_started: false,
            limit: None,
        }
    }

    /// Limits the size of the copy. The size includes the content of all files, and 4 KiB for each
    /// file, directory and link in a copied directory.
    #[must_use]
    pub fn with_max_size(self, max_size: ByteSize) -> Self {
        let remaining = max_size;
        Self {
            limit: Some(SizeLimit {
                max_size,
                remaining,
            }),
            ..self
        }
    }

    /// Creates the next file, directory or link. An existing file or link is replaced. The contents
    /// of an existing directory are kept, and new entries are added.
    ///
    /// # Errors
    ///
    /// Fails if the entry contains an invalid name, if the copy itself is a link or exceeds its
    /// maximum size, or if a file operation fails.
    pub fn add(&mut self, entry: &Entry) -> Result<(), CopyError> {
        self.close_file()?;
        if !entry.path.is_empty() {
            self.count(ENTRY_SIZE)?;
        }
        for name in &entry.path {
            check_name(name)?;
        }
        let mut path = self.parent_path.join(&self.name);
        path.extend(&entry.path);
        let (directory, name) = self.directory_of(entry)?;
        let directory = directory.as_ref().unwrap_or(&self.parent);
        match &entry.kind {
            EntryKind::Directory => {
                // The owner needs write access to create the entries of the directory.
                match mkdirat(directory, name, permissions(entry.mode | 0o700)) {
                    Ok(()) => {}
                    Err(Errno::EXIST) => {
                        let flags = DIRECTORY | OFlags::NOFOLLOW;
                        let there = openat(directory, name, flags, Mode::empty());
                        there.map_err(refused("copy a directory to", &path))?;
                    }
                    Err(error) => return Err(refused("create", &path)(error)),
                }
            }
            EntryKind::File => {
                remove_old(directory, name, &path)?;
                let flags = OFlags::WRONLY
                    | OFlags::CREATE
                    | OFlags::EXCL
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC;
                let file = openat(directory, name, flags, permissions(entry.mode));
                let file = file.map_err(refused("create", &path))?;
                self.file = Some((File::from(file), path));
            }
            // The next copy to the same path would follow the link. The sender resolves the path of
            // the copy, so it never has to send one.
            EntryKind::Link { .. } if entry.path.is_empty() => {
                return Err(CopyError::LinkAsCopy(path));
            }
            EntryKind::Link { target } => {
                remove_old(directory, name, &path)?;
                symlinkat(target, directory, name).map_err(refused("create", &path))?;
            }
            // A newer version of the sender has sent an unknown kind of entry.
            _ => return Err(CopyError::NothingToCopy(path)),
        }
        self.has_started = true;
        Ok(())
    }

    /// Ends the copy.
    ///
    /// # Errors
    ///
    /// Fails if the content of the last file was not written, or if the sender has sent no file.
    pub fn finish(mut self) -> Result<(), CopyError> {
        self.close_file()?;
        if !self.has_started {
            return Err(CopyError::NothingSent(self.parent_path.join(&self.name)));
        }
        Ok(())
    }

    /// Closes the current file, after its last content.
    fn close_file(&mut self) -> Result<(), CopyError> {
        let Some((file, path)) = self.file.take() else {
            return Ok(());
        };
        close(file).map_err(|source| CopyError::Refused {
            action: "write",
            path,
            source,
        })
    }

    /// Appends content to the current file.
    ///
    /// # Errors
    ///
    /// Fails if the last entry is not a file, the copy exceeds its maximum size, or the write
    /// fails.
    pub fn write(&mut self, content: &[u8]) -> Result<(), CopyError> {
        self.count(ByteSize::from_usize(content.len()))?;
        let (file, path) = self.file.as_mut().ok_or(CopyError::StrayContent)?;
        file.write_all(content)
            .map_err(|source| CopyError::Refused {
                action: "write",
                path: path.clone(),
                source,
            })
    }

    /// Subtracts data of the sender from the remaining size.
    fn count(&mut self, size: ByteSize) -> Result<(), CopyError> {
        if let Some(limit) = &mut self.limit {
            let max_size = limit.max_size;
            let remaining = limit.remaining.checked_sub(size);
            limit.remaining = remaining.ok_or(CopyError::TooLarge { max_size })?;
        }
        Ok(())
    }

    /// Opens the directory that will contain an entry, and returns it with the name of the entry.
    /// Returns `None` for the parent directory of the copy itself.
    fn directory_of<'a>(
        &'a self,
        entry: &'a Entry,
    ) -> Result<(Option<OwnedFd>, &'a OsStr), CopyError> {
        let mut path = self.parent_path.clone();
        let mut directory: Option<OwnedFd> = None;
        let mut name = self.name.as_os_str();
        for next in &entry.path {
            path.push(name);
            let from = directory.as_ref().unwrap_or(&self.parent);
            let opened = openat(from, name, DIRECTORY | OFlags::NOFOLLOW, Mode::empty());
            directory = Some(opened.map_err(refused("open", &path))?);
            name = OsStr::new(next);
        }
        Ok((directory, name))
    }
}

/// Splits the path of a copy into the directory and the name.
fn split(path: &Path) -> Result<(&Path, &OsStr), CopyError> {
    let name = path.file_name();
    let name = name.ok_or_else(|| CopyError::InvalidName(path.display().to_string()))?;
    let parent = path.parent().filter(|path| *path != Path::new(""));
    Ok((parent.unwrap_or(Path::new(".")), name))
}

/// Returns the error for a path that leads through a link of another user.
fn foreign_link(path: &Path, link: PathBuf) -> CopyError {
    CopyError::ForeignLink {
        path: path.to_owned(),
        link,
    }
}

/// Removes an existing file or link before it is replaced. Hard links to the old file and the
/// target of a symbolic link keep their content, and nothing is written to a device or a pipe.
fn remove_old(directory: &OwnedFd, name: &OsStr, path: &Path) -> Result<(), CopyError> {
    match unlinkat(directory, name, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        // macOS returns `EPERM` for a directory, as in POSIX.
        Err(Errno::ISDIR | Errno::PERM) if path.is_dir() => {
            Err(CopyError::IsDirectory(path.to_owned()))
        }
        Err(error) => Err(refused("replace", path)(error)),
    }
}

/// Checks that a name is a single path component, and not `.` or `..`.
fn check_name(name: &str) -> Result<(), CopyError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err(CopyError::InvalidName(name.to_owned()));
    }
    Ok(())
}

/// Returns the permission bits without setuid, setgid and the sticky bit.
#[cfg_attr(
    target_os = "linux",
    expect(clippy::useless_conversion, reason = "the type is smaller on macOS")
)]
fn permissions(mode: u32) -> Mode {
    Mode::from_bits_truncate((mode & 0o777).try_into().unwrap_or(0))
}

/// Returns a function that converts an error of the operating system.
fn refused(action: &'static str, path: &Path) -> impl FnOnce(Errno) -> CopyError {
    let path = path.to_owned();
    move |error| CopyError::Refused {
        action,
        path,
        source: error.into(),
    }
}
