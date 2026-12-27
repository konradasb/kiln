//! The sender, which reads files and directories.

use std::fs::{self, File, Metadata, ReadDir};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kiln_agent_protocol::{Entry, EntryKind, MAX_CONTENT_SIZE};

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
    let metadata = fs::metadata(path).map_err(refused("read", path))?;
    send_one(path, Vec::new(), &metadata, &mut hand_over)?;
    let mut open = Vec::new();
    if metadata.is_dir() {
        open.push(OpenDirectory::new(path, Vec::new())?);
    }
    // An explicit stack instead of recursion, because a deep tree could overflow the thread stack.
    while let Some(directory) = open.last_mut() {
        let Some((path, names)) = directory.next_child()? else {
            open.pop();
            continue;
        };
        let metadata = fs::symlink_metadata(&path).map_err(refused("read", &path))?;
        send_one(&path, names.clone(), &metadata, &mut hand_over)?;
        if metadata.is_dir() {
            open.push(OpenDirectory::new(&path, names)?);
        }
    }
    Ok(())
}

/// A directory whose entries are being sent.
struct OpenDirectory {
    /// The path of the directory.
    path: PathBuf,
    /// The path components relative to the root of the copy.
    names: Vec<String>,
    /// The remaining entries.
    children: ReadDir,
}

impl OpenDirectory {
    /// Opens a directory.
    fn new(path: &Path, names: Vec<String>) -> Result<Self, CopyError> {
        Ok(Self {
            path: path.to_owned(),
            names,
            children: fs::read_dir(path).map_err(refused("read", path))?,
        })
    }

    /// Returns the path of the next entry, and its components relative to the root of the copy.
    fn next_child(&mut self) -> Result<Option<(PathBuf, Vec<String>)>, CopyError> {
        let Some(child) = self.children.next() else {
            return Ok(None);
        };
        let path = child.map_err(refused("read", &self.path))?.path();
        let name = path.file_name().and_then(|name| name.to_str());
        let name = name.ok_or_else(|| CopyError::UnreadableName(path.clone()))?;
        let mut names = self.names.clone();
        names.push(name.to_owned());
        Ok(Some((path, names)))
    }
}

/// Sends one file, directory or link.
fn send_one<E: From<CopyError>>(
    path: &Path,
    names: Vec<String>,
    metadata: &Metadata,
    hand_over: &mut impl FnMut(Piece<'_>) -> Result<(), E>,
) -> Result<(), E> {
    let kind = if metadata.is_file() {
        EntryKind::File
    } else if metadata.is_dir() {
        EntryKind::Directory
    } else if metadata.is_symlink() {
        let target = fs::read_link(path).map_err(refused("read", path))?;
        let target = target.into_os_string().into_string();
        EntryKind::Link {
            target: target.map_err(|_| CopyError::UnreadableName(path.to_owned()))?,
        }
    } else {
        return Err(CopyError::NothingToCopy(path.to_owned()).into());
    };
    // The file is opened first. If this fails, the receiver does not create an empty file.
    let file = match kind {
        EntryKind::File => Some(File::open(path).map_err(refused("open", path))?),
        _ => None,
    };
    hand_over(Piece::Entry(Entry {
        path: names,
        kind,
        mode: metadata.permissions().mode() & 0o777,
    }))?;
    file.map_or(Ok(()), |file| send_content(path, file, hand_over))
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
fn refused(action: &'static str, path: &Path) -> impl FnOnce(io::Error) -> CopyError {
    let path = path.to_owned();
    move |source| CopyError::Refused {
        action,
        path,
        source,
    }
}
