//! The files that an image refers to.
//!
//! The author of an image chooses the names in it, for example the name of a backing file. If Kiln
//! opened these files, the author could read any file of the host from a guest. The user therefore
//! names the files, and the names in the image only select one of them.

use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::FormatError;
use crate::image_map::MAX_FILES;
use crate::source_file::SourceFile;

/// A file that an image may refer to.
#[derive(Clone, Copy, Debug)]
pub struct ReferencedFile<'file> {
    /// The path that the user specified. Only its last component is compared with the image.
    pub path: &'file Path,
    /// The file, open for reading.
    pub file: &'file File,
}

/// The files that an image may refer to, and those that it has referred to until now.
#[derive(Debug)]
pub(crate) struct FileSet<'file> {
    /// The files.
    files: &'file [ReferencedFile<'file>],
    /// Whether the image refers to each file.
    are_used: Vec<bool>,
}

impl<'file> FileSet<'file> {
    /// Returns a set of files that the image has not referred to yet.
    ///
    /// # Errors
    ///
    /// Fails if there are too many files, or if two files have the same name.
    pub(crate) fn new(files: &'file [ReferencedFile<'file>]) -> Result<Self, FormatError> {
        // The image itself is a file too.
        if files.len() >= MAX_FILES {
            return Err(FormatError::TooManyFiles);
        }
        let names = || files.iter().map(|file| file.path.file_name());
        for (index, name) in names().enumerate() {
            if names()
                .skip(index.saturating_add(1))
                .any(|other| other == name)
            {
                return Err(FormatError::SameName {
                    name: shown(name.unwrap_or_default()),
                });
            }
        }
        Ok(Self {
            files,
            are_used: vec![false; files.len()],
        })
    }

    /// Returns the file for a reference in the image, which no other part of the image uses.
    ///
    /// # Errors
    ///
    /// Fails if the user has not named the file, or if the image has already referred to it.
    pub(crate) fn take(&mut self, reference: &[u8]) -> Result<SourceFile<'file>, FormatError> {
        let name = Path::new(OsStr::from_bytes(reference)).file_name();
        let mut files = self.files.iter();
        let index = files.position(|file| name.is_some() && file.path.file_name() == name);
        let found = index.and_then(|index| {
            let file = self.files.get(index)?;
            Some((index, file, self.are_used.get_mut(index)?))
        });
        let Some((index, file, is_used)) = found else {
            return Err(FormatError::NotNamed {
                name: shown(OsStr::from_bytes(reference)),
            });
        };
        if *is_used {
            return Err(FormatError::ReferencedTwice {
                name: shown(OsStr::from_bytes(reference)),
            });
        }
        *is_used = true;
        // The set contains fewer files than an index can address.
        let index = u8::try_from(index.saturating_add(1)).unwrap_or(u8::MAX);
        SourceFile::new(file.file, index)
    }

    /// Checks that the image refers to all files. Otherwise, the user has named a wrong file.
    pub(crate) fn check_all_used(&self) -> Result<(), FormatError> {
        let mut files = self.files.iter().zip(&self.are_used);
        match files.find(|(_, is_used)| !**is_used) {
            None => Ok(()),
            Some((file, _)) => Err(FormatError::NotReferenced {
                name: shown(file.path.as_os_str()),
            }),
        }
    }
}

/// Returns a file name for a message.
pub(crate) fn shown(name: &OsStr) -> String {
    name.to_string_lossy().into_owned()
}
