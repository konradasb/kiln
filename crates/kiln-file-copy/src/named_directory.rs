//! The directory that the path of a copy names, for a receiver with more rights than other users of
//! the system.
//!
//! The guest agent receives files as root. The path can pass through directories of other users,
//! who can replace each of their files by a symbolic link. The kernel would follow such a link with
//! the rights of root. This module therefore opens one directory of the path after another, and
//! follows each link itself:
//!
//! - a link of a trusted user always, such as `/var/run`;
//! - a link of another user only if the path ends in a directory of this user, who can change the
//!   files there anyway. An example is `current`, which points to the latest release of a program.

use std::ffi::{OsStr, OsString};
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{CWD, FileType, Mode, OFlags, fstat, openat, readlinkat};
use rustix::io::Errno;

/// The flags for opening a directory only to find files in it. This needs no read permission.
#[cfg(target_os = "linux")]
const DIRECTORY: OFlags = OFlags::PATH.union(OFlags::DIRECTORY).union(OFlags::CLOEXEC);

/// The flags for opening a directory.
#[cfg(not(target_os = "linux"))]
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC);

/// The maximum number of links in a path, as in Linux.
const MAX_LINKS: usize = 40;

/// The reason why a directory was not opened.
#[derive(Debug)]
pub(crate) enum Obstacle {
    /// The system reported an error.
    System(Errno),
    /// The path leads through this link of another user, to a directory that does not belong to
    /// this user.
    ForeignLink(PathBuf),
}

impl From<Errno> for Obstacle {
    fn from(error: Errno) -> Self {
        Self::System(error)
    }
}

/// A symbolic link.
struct Link {
    /// The user who owns the link.
    owner: u32,
    /// The path in the link.
    target: PathBuf,
    /// Whether the link is in procfs. The kernel can follow it to a place that `target` does not
    /// describe, such as the root directory of a container.
    is_of_process: bool,
}

impl Link {
    /// Reads the owner and the target of one link. Another user cannot replace the link in between.
    #[cfg(target_os = "linux")]
    fn read(directory: &OwnedFd, name: &OsStr) -> Result<Self, Errno> {
        let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let link = openat(directory, name, flags, Mode::empty())?;
        let attributes = fstat(&link)?;
        if FileType::from_raw_mode(attributes.st_mode) != FileType::Symlink {
            return Err(Errno::NOTDIR);
        }
        Ok(Self {
            owner: attributes.st_uid,
            target: path_of(readlinkat(&link, c"", Vec::new())?),
            is_of_process: rustix::fs::fstatfs(&link)?.f_type == rustix::fs::PROC_SUPER_MAGIC,
        })
    }

    /// Reads the owner and the target of a link. macOS has no guest agent, and only tests use this.
    #[cfg(not(target_os = "linux"))]
    fn read(directory: &OwnedFd, name: &OsStr) -> Result<Self, Errno> {
        let flags = rustix::fs::AtFlags::SYMLINK_NOFOLLOW;
        let attributes = rustix::fs::statat(directory, name, flags)?;
        if FileType::from_raw_mode(attributes.st_mode) != FileType::Symlink {
            return Err(Errno::NOTDIR);
        }
        Ok(Self {
            owner: attributes.st_uid,
            target: path_of(readlinkat(directory, name, Vec::new())?),
            is_of_process: false,
        })
    }
}

/// Opens the directory with this path, and follows links only as the module describes.
pub(crate) fn open(path: &Path, trusted_users: &[u32]) -> Result<OwnedFd, Obstacle> {
    let mut directory = open_start(path)?;
    let mut names = names_of(path);
    // The path of `directory`, for error messages.
    let mut place = start_of(path).to_owned();
    let mut foreign_link: Option<(u32, PathBuf)> = None;
    let mut link_count = 0;
    while let Some(name) = names.pop() {
        let flags = DIRECTORY | OFlags::NOFOLLOW;
        match openat(&directory, &name, flags, Mode::empty()) {
            Ok(next) => {
                directory = next;
                place.push(name);
                continue;
            }
            // This can be a link.
            Err(Errno::NOTDIR | Errno::LOOP) => {}
            Err(error) => return Err(error.into()),
        }
        let link = Link::read(&directory, &name)?;
        link_count += 1;
        if link_count > MAX_LINKS {
            return Err(Errno::LOOP.into());
        }
        if !trusted_users.contains(&link.owner) {
            let path = place.join(&name);
            match &foreign_link {
                Some((owner, _)) if *owner != link.owner => {
                    return Err(Obstacle::ForeignLink(path));
                }
                Some(_) => {}
                None => foreign_link = Some((link.owner, path)),
            }
        }
        if link.is_of_process {
            // No user can replace this link.
            directory = openat(&directory, &name, DIRECTORY, Mode::empty())?;
            place.push(name);
            continue;
        }
        if link.target.is_absolute() {
            directory = open_start(&link.target)?;
            start_of(&link.target).clone_into(&mut place);
        }
        names.extend(names_of(&link.target));
    }
    if let Some((owner, link)) = foreign_link
        && fstat(&directory)?.st_uid != owner
    {
        return Err(Obstacle::ForeignLink(link));
    }
    Ok(directory)
}

/// Opens the directory in which a path starts.
fn open_start(path: &Path) -> Result<OwnedFd, Errno> {
    openat(CWD, start_of(path), DIRECTORY, Mode::empty())
}

/// Returns the directory in which a path starts.
fn start_of(path: &Path) -> &Path {
    Path::new(if path.is_absolute() { "/" } else { "." })
}

/// Returns the names in a path, the last one first.
fn names_of(path: &Path) -> Vec<OsString> {
    let names = path.components().rev().filter_map(|component| {
        let is_name = matches!(component, Component::Normal(_) | Component::ParentDir);
        is_name.then(|| component.as_os_str().to_owned())
    });
    names.collect()
}

/// Converts the target of a link.
fn path_of(target: std::ffi::CString) -> PathBuf {
    OsString::from_vec(target.into_bytes()).into()
}
