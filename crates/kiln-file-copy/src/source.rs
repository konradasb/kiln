//! The sender, which reads files and directories.
//!
//! The guest agent sends as root, while other users of the guest can change the files. The sender
//! therefore opens each file relative to its open directory, and does not follow links in it.
//! Otherwise, a user could replace a file or a directory by a link during a copy, and the copy
//! would contain files that this user cannot read.

use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kiln_agent_protocol::{Entry, EntryKind, MAX_CONTENT_SIZE};
use rustix::fs::{AtFlags, CWD, Dir, FileType, Mode, OFlags, openat, readlinkat, statat};
use rustix::path::Arg;

use crate::CopyError;

/// A part of a copy. Parts are sent in the order in which the receiver processes them.
#[derive(Debug)]
pub enum Piece<'a> {
    /// The next file, directory or link.
    Entry(Entry),
    /// The next content of the current file. It is never empty.
    Content(&'a [u8]),
}

/// Reads a file or a directory tree, and passes each part to `hand_over`.
///
/// If `path` is a symbolic link, its target is copied. Links within a directory are copied as
/// links.
///
/// # Errors
///
/// Fails if a file cannot be read, has a name that is not valid UTF-8, or has an unsupported type.
/// `hand_over` may have received some parts by then. An error of `hand_over` is returned unchanged.
pub fn send<E: From<CopyError>>(
    path: &Path,
    mut hand_over: impl FnMut(Piece<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let source = Source::open(CWD, path, path, AtFlags::empty())?;
    let mut open = Vec::new();
    open.extend(send_one(path, Vec::new(), source, &mut hand_over)?);
    // An explicit stack instead of recursion, because a deep tree could overflow the thread stack.
    while let Some(directory) = open.last_mut() {
        let Some(name) = directory.next_name()? else {
            open.pop();
            continue;
        };
        let path = directory.path.join(&name);
        let source = Source::open(directory.file()?, &name, &path, AtFlags::SYMLINK_NOFOLLOW)?;
        let mut names = directory.names.clone();
        names.push(name);
        open.extend(send_one(&path, names, source, &mut hand_over)?);
    }
    Ok(())
}

/// A file, directory or link that is open or has been read. Its content cannot become that of
/// another file.
#[derive(Debug)]
pub(crate) enum Source {
    /// A regular file.
    File(File, Metadata),
    /// A directory.
    Directory(File, Metadata),
    /// The target of a symbolic link.
    Link(String),
}

impl Source {
    /// Opens the file with this name in a directory. `path` is its path for error messages. With
    /// `SYMLINK_NOFOLLOW`, a link is not followed.
    pub(crate) fn open(
        directory: impl AsFd,
        name: impl Arg + Copy,
        path: &Path,
        links: AtFlags,
    ) -> Result<Self, CopyError> {
        let nothing = || CopyError::NothingToCopy(path.to_owned());
        // The type is checked before the file is opened, because this can have an effect on a
        // device.
        let found = statat(&directory, name, links).map_err(refused("read", path))?;
        let kind = FileType::from_raw_mode(found.st_mode);
        match kind {
            FileType::RegularFile | FileType::Directory => {}
            FileType::Symlink => {
                let target = readlinkat(&directory, name, Vec::new());
                let target = target.map_err(refused("read", path))?.into_string();
                let target = target.map_err(|_| CopyError::UnreadableName(path.to_owned()))?;
                return Ok(Self::Link(target));
            }
            _ => return Err(nothing()),
        }
        // Another program can replace the file after the check. The flags then prevent that this
        // process follows a link, or waits for the other end of a pipe.
        let mut flags = OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
        if links.contains(AtFlags::SYMLINK_NOFOLLOW) {
            flags |= OFlags::NOFOLLOW;
        }
        let file = openat(&directory, name, flags, Mode::empty());
        let file = File::from(file.map_err(refused("open", path))?);
        let metadata = file.metadata().map_err(refused("read", path))?;
        if metadata.is_file() {
            Ok(Self::File(file, metadata))
        } else if metadata.is_dir() {
            Ok(Self::Directory(file, metadata))
        } else {
            Err(nothing())
        }
    }
}

/// A directory whose entries are being sent.
struct OpenDirectory {
    /// The path of the directory, for error messages.
    path: PathBuf,
    /// The path components relative to the root of the copy.
    names: Vec<String>,
    /// The directory, at the position of the next entry.
    entries: Dir,
}

impl OpenDirectory {
    /// Returns the open directory.
    fn file(&self) -> Result<BorrowedFd<'_>, CopyError> {
        self.entries.fd().map_err(refused("read", &self.path))
    }

    /// Returns the name of the next entry.
    fn next_name(&mut self) -> Result<Option<String>, CopyError> {
        while let Some(entry) = self.entries.read() {
            let entry = entry.map_err(refused("read", &self.path))?;
            let name = entry.file_name();
            if name == c"." || name == c".." {
                continue;
            }
            let Ok(name) = name.to_str() else {
                let name = OsStr::from_bytes(name.to_bytes());
                return Err(CopyError::UnreadableName(self.path.join(name)));
            };
            return Ok(Some(name.to_owned()));
        }
        Ok(None)
    }
}

/// Sends one file, directory or link. Returns a directory for its entries.
fn send_one<E: From<CopyError>>(
    path: &Path,
    names: Vec<String>,
    source: Source,
    hand_over: &mut impl FnMut(Piece<'_>) -> Result<(), E>,
) -> Result<Option<OpenDirectory>, E> {
    let permissions = |metadata: &Metadata| metadata.permissions().mode() & 0o777;
    let (kind, mode, open) = match source {
        Source::File(file, metadata) => (EntryKind::File, permissions(&metadata), Some(file)),
        Source::Directory(file, metadata) => {
            (EntryKind::Directory, permissions(&metadata), Some(file))
        }
        // Links have no permissions of their own.
        Source::Link(target) => (EntryKind::Link { target }, 0o777, None),
    };
    let is_directory = kind == EntryKind::Directory;
    hand_over(Piece::Entry(Entry {
        path: names.clone(),
        kind,
        mode,
    }))?;
    match open {
        Some(file) if is_directory => Ok(Some(OpenDirectory {
            path: path.to_owned(),
            names,
            entries: Dir::new(file).map_err(refused("read", path))?,
        })),
        Some(file) => send_content(path, file, hand_over).map(|()| None),
        None => Ok(None),
    }
}

/// Sends the content of a file.
fn send_content<E: From<CopyError>>(
    path: &Path,
    mut file: File,
    hand_over: &mut impl FnMut(Piece<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let mut bytes = vec![0; MAX_CONTENT_SIZE];
    loop {
        match file.read(&mut bytes) {
            Ok(0) => return Ok(()),
            Ok(count) => hand_over(Piece::Content(bytes.get(..count).unwrap_or_default()))?,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(refused("read", path)(error).into()),
        }
    }
}

/// Returns a function that converts an I/O error.
fn refused<E: Into<io::Error>>(action: &'static str, path: &Path) -> impl FnOnce(E) -> CopyError {
    move |source| CopyError::Refused {
        action,
        path: path.to_owned(),
        source: source.into(),
    }
}
