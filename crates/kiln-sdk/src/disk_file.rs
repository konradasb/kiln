//! Opens the files of disks for a running VM, with or without the page cache of the host.
//!
//! The process of the VM cannot change the flags of a file that it receives, so the client opens
//! each file as the disk requires.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::Path;

use kiln_direct_io::{AlignmentError, PageCache};
use kiln_spec::DiskSpec;

/// Returns whether the files of a disk use or bypass the page cache of the host.
pub(crate) fn page_cache_of(disk: &DiskSpec) -> PageCache {
    if disk.direct_io {
        PageCache::Bypassed
    } else {
        PageCache::Used
    }
}

/// Opens a file of a disk. The options must contain [`PageCache::custom_flags`].
///
/// # Errors
///
/// Fails if the file cannot be opened, or if it does not support direct I/O, but must bypass the
/// page cache.
pub(crate) fn open(options: &OpenOptions, path: &Path, page_cache: PageCache) -> io::Result<File> {
    let file = open_unchecked(options, path, page_cache)?;
    page_cache.check(&file).map_err(|error| refusal(&error))?;
    Ok(file)
}

/// Creates a file of a disk, which must not exist. The options are those of [`open`].
///
/// # Errors
///
/// Fails like [`open`], or if the file exists.
pub(crate) fn create(
    options: &OpenOptions,
    path: &Path,
    page_cache: PageCache,
) -> io::Result<File> {
    let file = open_unchecked(options.clone().create_new(true), path, page_cache)?;
    if let Err(error) = page_cache.check(&file) {
        // Only a file that this function has certainly created is removed. A failed open can leave
        // an empty file, which is a valid new overlay.
        let _ = fs::remove_file(path);
        return Err(refusal(&error));
    }
    Ok(file)
}

/// Opens a file without a check of its support for direct I/O.
fn open_unchecked(options: &OpenOptions, path: &Path, page_cache: PageCache) -> io::Result<File> {
    options
        .open(path)
        .map_err(|error| match (page_cache, error.kind()) {
            // Linux refuses the flag `O_DIRECT` this way.
            (PageCache::Bypassed, ErrorKind::InvalidInput) => {
                refusal(&AlignmentError::NotSupported)
            }
            _ => error,
        })
}

/// Returns the error for a file without direct I/O, with its fix.
fn refusal(error: &AlignmentError) -> io::Error {
    let detail = format!(
        "{error}; use a file system with direct I/O, such as ext4 or XFS, or a disk without \
         `direct_io`"
    );
    io::Error::new(ErrorKind::Unsupported, detail)
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    #[test]
    fn a_file_that_existed_before_is_never_removed() {
        let path = env::temp_dir().join(format!("kiln-disk-file-{}", process::id()));
        fs::write(&path, "data").unwrap();
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        for page_cache in [PageCache::Used, PageCache::Bypassed] {
            let error = create(page_cache.apply_to(&mut options), &path, page_cache).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            assert_eq!(fs::read(&path).unwrap(), b"data");
        }
        fs::remove_file(path).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_new_file_on_a_tmpfs_is_removed() {
        let path = Path::new("/dev/shm").join(format!("kiln-disk-file-{}", process::id()));
        let page_cache = PageCache::Bypassed;
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        let error = create(page_cache.apply_to(&mut options), &path, page_cache).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unsupported);
        assert!(error.to_string().contains("without `direct_io`"), "{error}");
        // Older kernels refuse the open itself after the creation of the file.
        let left = fs::metadata(&path).map_or(0, |file| file.len());
        assert_eq!(left, 0);
        let _ = fs::remove_file(path);
    }
}
