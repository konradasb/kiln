//! The initramfs of a VM from a container image.
//!
//! It is an archive in the `newc` format of cpio, which the kernel unpacks to its first root
//! filesystem. It contains the guest agent as the init process, and the configuration of the guest.

use std::fs;
use std::io;
use std::path::Path;

use kiln_agent_protocol::{CONFIGURATION_PATH, GuestConfiguration};
use kiln_error_codes::ErrorCode;

use crate::failure::Failure;

/// The start of the header of each file.
const MAGIC: &str = "070701";

/// The name of the entry that ends the archive.
const END: &str = "TRAILER!!!";

/// The names and the contents of all files start at a multiple of this number of bytes.
const ALIGNMENT: usize = 4;

/// The type of a regular file in the mode.
const REGULAR_FILE: u32 = 0o100_000;

/// The type of a directory in the mode.
const DIRECTORY: u32 = 0o040_000;

/// The type of a character device in the mode.
const CHARACTER_DEVICE: u32 = 0o020_000;

/// A file in the archive.
#[derive(Clone, Copy, Debug, Default)]
struct Entry<'a> {
    /// The path without a leading slash.
    path: &'a str,
    /// The type and the permissions.
    mode: u32,
    /// The major and the minor number of a device.
    device: (u32, u32),
    /// The content.
    content: &'a [u8],
}

/// Returns the archive for a guest. `agent` is the path of the guest agent.
pub(super) fn archive(agent: &Path, guest: &GuestConfiguration) -> Result<Vec<u8>, Failure> {
    let program = fs::read(agent).map_err(|error| not_readable(agent, &error))?;
    let configuration = guest.to_bytes();
    let configuration = configuration.map_err(|error| not_readable(agent, &error))?;
    Ok(write(&[
        directory("dev"),
        // The mount point of the root disk.
        directory("root"),
        // The kernel opens the console for the init process before a devtmpfs is mounted.
        device("dev/console", 0o600, (5, 1)),
        device("dev/null", 0o666, (1, 3)),
        Entry {
            path: "init",
            mode: REGULAR_FILE | 0o700,
            content: &program,
            ..Entry::default()
        },
        Entry {
            path: CONFIGURATION_PATH.trim_start_matches('/'),
            mode: REGULAR_FILE | 0o600,
            content: &configuration,
            ..Entry::default()
        },
        Entry {
            path: END,
            ..Entry::default()
        },
    ]))
}

/// Returns an entry for a directory.
fn directory(path: &str) -> Entry<'_> {
    Entry {
        path,
        mode: DIRECTORY | 0o755,
        ..Entry::default()
    }
}

/// Returns an entry for a character device.
fn device(path: &str, permissions: u32, device: (u32, u32)) -> Entry<'_> {
    Entry {
        path,
        mode: CHARACTER_DEVICE | permissions,
        device,
        ..Entry::default()
    }
}

/// Writes an archive with these entries.
fn write(entries: &[Entry<'_>]) -> Vec<u8> {
    let mut archive = Vec::new();
    for (number, entry) in (1_u32..).zip(entries) {
        // The sizes are far below 4 GiB.
        let size = |bytes: usize| u32::try_from(bytes).unwrap_or(u32::MAX);
        let fields = [
            number,
            entry.mode,
            // The user, the group, the number of links and the time.
            0,
            0,
            1,
            0,
            size(entry.content.len()),
            // The device of the archive.
            0,
            0,
            entry.device.0,
            entry.device.1,
            // The name ends with a zero byte.
            size(entry.path.len()).saturating_add(1),
            // The checksum, which this variant of the format does not have.
            0,
        ];
        archive.extend(MAGIC.bytes());
        for field in fields {
            archive.extend(format!("{field:08x}").bytes());
        }
        archive.extend(entry.path.bytes());
        archive.push(0);
        pad(&mut archive);
        archive.extend(entry.content);
        pad(&mut archive);
    }
    archive
}

/// Appends zeros up to the next multiple of [`ALIGNMENT`].
fn pad(archive: &mut Vec<u8>) {
    archive.resize(archive.len().next_multiple_of(ALIGNMENT), 0);
}

/// Returns the failure for an agent that cannot be read.
fn not_readable(agent: &Path, error: &io::Error) -> Failure {
    Failure {
        code: ErrorCode::BootFilesNotFound,
        detail: format!("cannot read the guest agent {}: {error}", agent.display()),
        fix: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_archive_has_the_format_of_cpio() {
        let archive = write(&[
            Entry {
                path: "init",
                mode: REGULAR_FILE | 0o700,
                content: b"12345",
                ..Entry::default()
            },
            device("dev/null", 0o666, (1, 3)),
        ]);
        let expected = "070701\
            00000001000081c00000000000000000000000010000000000000005\
            000000000000000000000000000000000000000500000000\
            init\0\0\
            12345\0\0\0\
            070701\
            00000002000021b600000000000000000000000100000000\
            0000000000000000000000000000000100000003\
            0000000900000000\
            dev/null\0\0";
        assert_eq!(String::from_utf8(archive).unwrap(), expected);
    }
}
