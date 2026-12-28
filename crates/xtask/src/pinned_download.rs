//! Downloads of external programs for tests and benchmarks.
//!
//! Each file is pinned by its checksum, so all machines use identical files. A file is downloaded
//! once, and kept in `.lab/downloads`.

use std::fmt::Write;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::process::{self, ProcessError};

/// The directory for downloads, relative to the workspace root.
const DOWNLOADS_DIRECTORY: &str = ".lab/downloads";

/// The error of a download.
#[derive(Debug, Error)]
pub(crate) enum DownloadError {
    /// The program for the download or for the extraction failed.
    #[error(transparent)]
    Process(#[from] ProcessError),
    /// A file could not be read or written.
    #[error("{}: {source}", path.display())]
    File {
        /// The file.
        path: PathBuf,
        /// The error of the operating system.
        source: io::Error,
    },
    /// The checksum of a download does not match the pinned checksum.
    #[error("{url} has SHA-256 {actual}, but {expected} is pinned")]
    Checksum {
        /// The URL of the download.
        url: String,
        /// The pinned checksum.
        expected: &'static str,
        /// The checksum of the downloaded file.
        actual: String,
    },
}

/// A file to download, with the programs that it contains.
pub(crate) struct Asset {
    /// The URL.
    pub(crate) url: String,
    /// The SHA-256 checksum in hexadecimal notation.
    pub(crate) sha256: &'static str,
    /// The contents.
    pub(crate) contents: Contents,
}

/// The contents of a file.
pub(crate) enum Contents {
    /// A single program, with its name after the installation.
    Program(&'static str),
    /// A compressed archive. For each program, the list contains the path in the archive and the
    /// name after the installation.
    Archive(ArchiveFormat, Vec<(String, &'static str)>),
}

/// The format of an archive.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ArchiveFormat {
    /// A tar archive, compressed with gzip.
    TarGzip,
    /// A zip archive.
    Zip,
}

impl ArchiveFormat {
    /// Returns the command that extracts files into a directory.
    fn extraction<'a>(
        self,
        archive: &Path,
        files: impl Iterator<Item = &'a String>,
        directory: &Path,
    ) -> Command {
        let mut command;
        match self {
            Self::TarGzip => {
                command = Command::new("tar");
                command.args(["--extract", "--gzip", "--file"]).arg(archive);
                command.arg("--directory").arg(directory).args(files);
            }
            Self::Zip => {
                command = Command::new("unzip");
                command.args(["-q", "-o"]).arg(archive);
                command.args(files).arg("-d").arg(directory);
            }
        }
        command
    }
}

impl Asset {
    /// Installs the programs of this file in `programs`, which is created if it does not exist.
    ///
    /// A file with the pinned checksum is not downloaded again.
    pub(crate) fn install(&self, programs: &Path) -> Result<(), DownloadError> {
        let downloads = process::workspace_root().join(DOWNLOADS_DIRECTORY);
        for path in [programs, &downloads] {
            fs::create_dir_all(path).map_err(|source| file_error(path, source))?;
        }
        install(self, &download(self, &downloads)?, programs)
    }
}

/// Downloads a file if it does not exist, and verifies its checksum.
fn download(asset: &Asset, downloads: &Path) -> Result<PathBuf, DownloadError> {
    // The path contains the checksum, because the names of some files do not contain their version.
    let path = downloads.join(format!("{}.download", asset.sha256));
    if !path.exists() {
        transfer(&asset.url, &path)?;
    }
    let actual = checksum::<Sha256>(&path).map_err(|source| file_error(&path, source))?;
    if actual == asset.sha256 {
        return Ok(path);
    }
    fs::remove_file(&path).map_err(|source| file_error(&path, source))?;
    Err(DownloadError::Checksum {
        url: asset.url.clone(),
        expected: asset.sha256,
        actual,
    })
}

/// Downloads a file without a check of its contents. An interrupted download leaves no file at this
/// path.
pub(crate) fn transfer(url: &str, path: &Path) -> Result<(), DownloadError> {
    let partial = path.with_extension("partial");
    process::run(
        Command::new("curl")
            .args([
                "--fail",
                "--silent",
                "--show-error",
                "--location",
                "--output",
            ])
            .arg(&partial)
            .arg(url),
    )?;
    fs::rename(&partial, path).map_err(|source| file_error(path, source))
}

/// Installs the programs of a downloaded file in `programs`.
fn install(asset: &Asset, download: &Path, programs: &Path) -> Result<(), DownloadError> {
    match &asset.contents {
        Contents::Program(name) => install_program(download, &programs.join(name)),
        Contents::Archive(format, members) => {
            let unpacked = programs.join("unpacked");
            fs::create_dir_all(&unpacked).map_err(|source| file_error(&unpacked, source))?;
            let files = members.iter().map(|(member, _)| member);
            process::run(&mut format.extraction(download, files, &unpacked))?;
            for (member, name) in members {
                install_program(&unpacked.join(member), &programs.join(name))?;
            }
            fs::remove_dir_all(&unpacked).map_err(|source| file_error(&unpacked, source))
        }
    }
}

/// Copies a program to its destination, and makes it executable.
fn install_program(from: &Path, to: &Path) -> Result<(), DownloadError> {
    process::run(
        Command::new("install")
            .args(["-m", "755"])
            .arg(from)
            .arg(to),
    )?;
    Ok(())
}

/// Returns the checksum of a file in hexadecimal notation.
pub(crate) fn checksum<Algorithm: Digest>(path: &Path) -> io::Result<String> {
    let mut digest = Algorithm::new();
    let mut file = BufReader::with_capacity(1 << 20, File::open(path)?);
    loop {
        let chunk = file.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        digest.update(chunk);
        let read = chunk.len();
        file.consume(read);
    }
    let mut hexadecimal = String::new();
    for byte in digest.finalize() {
        // Writing to a String cannot fail.
        let _ = write!(hexadecimal, "{byte:02x}");
    }
    Ok(hexadecimal)
}

/// Adds the path of the file to an error.
fn file_error(path: &Path, source: io::Error) -> DownloadError {
    DownloadError::File {
        path: path.to_owned(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_of_a_known_file() {
        let path = std::env::temp_dir().join(format!("kiln-xtask-sha256-{}", std::process::id()));
        fs::write(&path, "abc").unwrap();
        let checksum = checksum::<Sha256>(&path).unwrap();
        fs::remove_file(&path).unwrap();
        assert_eq!(
            checksum,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
