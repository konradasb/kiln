//! Downloads of cloud images, with the checksums that the distributions publish.
//!
//! A distribution replaces its image every few weeks, so a pinned checksum would soon refer to a
//! file that no longer exists. The checksum therefore comes from the server of the distribution, at
//! each run. The cache contains only the latest image of each distribution.

use std::error::Error;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use sha2::{Sha256, Sha512};

use super::CloudImage;
use crate::pinned_download;
use crate::process;

/// The number of hexadecimal digits in a SHA-256 checksum.
const SHA256_DIGITS: usize = 64;

/// The number of hexadecimal digits in a SHA-512 checksum. Debian publishes no other checksums.
const SHA512_DIGITS: usize = 128;

/// A line of a file with checksums.
#[derive(Debug, Eq, PartialEq)]
struct Entry<'a> {
    /// The name of the file.
    file: &'a str,
    /// Its SHA-256 or SHA-512 checksum in hexadecimal notation.
    checksum: &'a str,
}

impl<'a> Entry<'a> {
    /// Parses a line in the format of `sha256sum`, `CHECKSUM  FILE`, or in that of BSD, `SHA256
    /// (FILE) = CHECKSUM`. Returns nothing for other lines, such as those of a signature.
    fn parse(line: &'a str) -> Option<Self> {
        let (file, checksum) = if let Some(line) = line.strip_prefix("SHA256 (") {
            line.split_once(") = ")?
        } else {
            let (checksum, file) = line.split_once(' ')?;
            // The second character of the separator is `*` for binary files.
            (file.strip_prefix([' ', '*'])?, checksum)
        };
        let is_checksum = [SHA256_DIGITS, SHA512_DIGITS].contains(&checksum.len())
            && checksum.bytes().all(|digit| digit.is_ascii_hexdigit());
        is_checksum.then_some(Self { file, checksum })
    }

    /// Returns whether a file has this checksum.
    fn matches(&self, path: &Path) -> io::Result<bool> {
        let actual = if self.checksum.len() == SHA512_DIGITS {
            pinned_download::checksum::<Sha512>(path)?
        } else {
            pinned_download::checksum::<Sha256>(path)?
        };
        Ok(actual.eq_ignore_ascii_case(self.checksum))
    }
}

/// Downloads an image, unless `directory` already contains the current one, and returns its path.
pub(super) fn fetch(image: &CloudImage, directory: &Path) -> Result<PathBuf, Box<dyn Error>> {
    let checksums = format!("{}/{}", image.directory, image.checksums);
    let text = process::output(Command::new("curl").args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        // The checksum protects the image, but nothing else protects the checksum.
        "--proto",
        "=https",
        &checksums,
    ]))?;
    let entry = find(&text, image.file).map_err(|error| format!("{checksums}: {error}"))?;
    let path = directory.join(format!("{}.qcow2", image.name));
    if path.exists() && entry.matches(&path)? {
        return Ok(path);
    }
    let url = format!("{}/{}", image.directory, entry.file);
    println!("downloading {url}");
    pinned_download::transfer(&url, &path)?;
    if entry.matches(&path)? {
        return Ok(path);
    }
    fs::remove_file(&path)?;
    Err(format!("{url} does not have the checksum in {checksums}").into())
}

/// Returns the only entry whose file has this name, in which `*` stands for any text.
fn find<'a>(checksums: &'a str, name: &str) -> Result<Entry<'a>, String> {
    let entries = checksums.lines().filter_map(Entry::parse);
    let mut entries = entries.filter(|entry| has_name(entry.file, name));
    match (entries.next(), entries.next()) {
        (Some(entry), None) => Ok(entry),
        (None, _) => Err(format!("no checksum of {name}")),
        (Some(_), Some(_)) => Err(format!("several files with the name {name}")),
    }
}

/// Returns whether a file has a name, in which one `*` stands for any text.
fn has_name(file: &str, name: &str) -> bool {
    match name.split_once('*') {
        Some((start, end)) => {
            let rest = file.strip_prefix(start);
            rest.is_some_and(|rest| rest.ends_with(end))
        }
        None => file == name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_are_found_in_all_formats() {
        let (short, long) = ("0a".repeat(32), "0b".repeat(64));
        let text = format!(
            "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n\
             # bsd.qcow2: 583729152 bytes\nSHA256 (bsd.qcow2) = {short}\n\
             {short} *binary.img\n{short}  text-1.2-x86_64.qcow2\n{long}  long.qcow2\n\
             {long}  long.qcow2.json\niQIzBAEBCAAdFiEENvYS3PJ/fRpIqDXk2\n"
        );
        for (name, file, checksum) in [
            ("bsd.qcow2", "bsd.qcow2", &short),
            ("binary.img", "binary.img", &short),
            ("text-*-x86_64.qcow2", "text-1.2-x86_64.qcow2", &short),
            ("long.qcow2", "long.qcow2", &long),
        ] {
            assert_eq!(find(&text, name), Ok(Entry { file, checksum }));
        }
        assert!(
            find(&text, "missing.qcow2")
                .unwrap_err()
                .contains("no checksum")
        );
        assert!(find(&text, "long*").unwrap_err().contains("several files"));
    }

    #[test]
    fn a_file_is_compared_with_both_kinds_of_checksums() {
        let path = std::env::temp_dir().join(format!("kiln-xtask-image-{}", std::process::id()));
        fs::write(&path, "abc").unwrap();
        for (checksum, is_correct) in [
            (
                "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD",
                true,
            ),
            (
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
                 2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
                true,
            ),
            (&"00".repeat(32), false),
            (&"00".repeat(64), false),
        ] {
            let entry = Entry {
                file: "abc",
                checksum,
            };
            assert_eq!(entry.matches(&path).unwrap(), is_correct);
        }
        fs::remove_file(&path).unwrap();
    }
}
