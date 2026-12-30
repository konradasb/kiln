//! The signature of the program for macOS.
//!
//! macOS runs only signed programs, and only a signature with an entitlement permits the use of
//! Hypervisor.framework. The signature needs no certificate. The linker creates one without
//! entitlements, and the tools of Apple exist only on a Mac, but releases are built on Linux. This
//! module therefore replaces the signature of the linker.
//!
//! The signature is at the end of the file. It consists of blobs with big-endian numbers: a *code
//! directory* with the hash of each block of the program and of each other blob, and the
//! entitlements as text and as DER.

use std::path::Path;
use std::{fs, io};

use sha2::{Digest, Sha256};
use thiserror::Error;

/// The entitlements of the program, which tests on a Mac use too.
const ENTITLEMENTS: &str = include_str!("../../../lab/mac-hypervisor/entitlements.plist");

/// The only entitlement in [`ENTITLEMENTS`].
const HYPERVISOR: &str = "com.apple.security.hypervisor";

/// The start of a program for a 64-bit processor.
const MAGIC: u32 = 0xfeed_facf;
/// The size of the header, which the load commands follow.
const HEADER_SIZE: usize = 32;
/// The load command that describes a segment.
const SEGMENT: u32 = 0x19;
/// The load command with the position of the signature.
const SIGNATURE: u32 = 0x1d;
/// The alignment of segments in memory.
const PAGE_SIZE: u64 = 16 << 10;

/// The types of blobs.
const SIGNATURE_BLOB: u32 = 0xfade_0cc0;
/// The hashes of the program and of the other blobs. See [`code_directory`].
const CODE_DIRECTORY_BLOB: u32 = 0xfade_0c02;
/// An empty list of requirements for the signatures of libraries.
const REQUIREMENTS_BLOB: u32 = 0xfade_0c01;
/// The entitlements as text.
const TEXT_BLOB: u32 = 0xfade_7171;
/// The entitlements as DER, which the kernel reads.
const DER_BLOB: u32 = 0xfade_7172;

/// The number of blobs that the code directory can have a hash of. Each has a fixed number, called
/// slot.
const SLOTS: u32 = 7;
/// The size of a code directory without the name and the hashes.
const DIRECTORY_SIZE: usize = 88;
/// The version of a code directory that describes the segment `__TEXT`.
const DIRECTORY_VERSION: u32 = 0x2_0400;
/// The signature has no certificate.
const AD_HOC: u32 = 2;
/// The file is a program, and not a library.
const MAIN_PROGRAM: u64 = 1;
/// The size of the blocks with a hash each.
const BLOCK_SIZE: usize = 4096;
/// The size of a hash, its algorithm (SHA-256), the platform (any), and the binary logarithm of
/// [`BLOCK_SIZE`].
const HASHES: [u8; 4] = [32, 2, 0, 12];

/// The error of a program that could not be signed.
#[derive(Debug, Error)]
pub(crate) enum SignatureError {
    /// The file could not be read or replaced.
    #[error("cannot sign the program for macOS: {0}")]
    File(#[from] io::Error),
    /// The file does not have the format that the linker creates.
    #[error("cannot sign the program for macOS: it has no valid {0}")]
    Format(&'static str),
}

/// Replaces the signature of a program with one that permits the use of Hypervisor.framework.
pub(crate) fn sign(program: &Path, name: &str) -> Result<(), SignatureError> {
    let signed = with_signature(fs::read(program)?, name)?;
    // macOS remembers the signature of a file that has run, so this must be a new file.
    let new = program.with_extension("signed");
    fs::write(&new, signed)?;
    fs::set_permissions(&new, fs::metadata(program)?.permissions())?;
    Ok(fs::rename(&new, program)?)
}

/// Returns a program with a new signature.
fn with_signature(mut program: Vec<u8>, name: &str) -> Result<Vec<u8>, SignatureError> {
    let signature = find(&program, |command, _| command == SIGNATURE);
    let signature = signature.ok_or(SignatureError::Format("signature of the linker"))?;
    let data = find(&program, |_, segment| segment == b"__LINKEDIT");
    let data = data.ok_or(SignatureError::Format("segment `__LINKEDIT`"))?;
    let text = find(&program, |_, segment| segment == b"__TEXT");
    let text = text.ok_or(SignatureError::Format("segment `__TEXT`"))?;
    let text = [
        read_u64(&program, text + 40)?,
        read_u64(&program, text + 48)?,
    ];

    let end = to_usize(read_u32(&program, signature + 8)?)?;
    if end > program.len() || end <= signature {
        return Err(SignatureError::Format("position of its signature"));
    }
    program.truncate(end);
    // The blobs, and their slots.
    let blobs = [
        (2, blob(REQUIREMENTS_BLOB, &[0; 4])?),
        (5, blob(TEXT_BLOB, ENTITLEMENTS.as_bytes())?),
        (SLOTS, blob(DER_BLOB, &entitlements_as_der(HYPERVISOR)?)?),
    ];
    // The program contains the size of its signature, so this must be correct before the hashes
    // are computed. They do not change the size.
    let size = signature_blob(&program, name, text, &blobs)?.len();
    let size = size.next_multiple_of(16);
    let start_of_data = read_u64(&program, data + 40)?;
    let size_of_data = u64::try_from(end + size).ok();
    let size_of_data = size_of_data.and_then(|end| end.checked_sub(start_of_data));
    let size_of_data = size_of_data.ok_or(SignatureError::Format("segment `__LINKEDIT`"))?;
    let space_of_data = size_of_data.next_multiple_of(PAGE_SIZE);
    write(&mut program, signature + 12, &to_u32(size)?.to_le_bytes())?;
    write(&mut program, data + 32, &space_of_data.to_le_bytes())?;
    write(&mut program, data + 48, &size_of_data.to_le_bytes())?;

    let blob = signature_blob(&program, name, text, &blobs)?;
    program.extend_from_slice(&blob);
    program.resize(end + size, 0);
    Ok(program)
}

/// Returns the position of the first load command for which `is_wanted` returns true. The function
/// receives the number of the command, and the name of the segment if the command describes one.
fn find(program: &[u8], is_wanted: impl Fn(u32, &[u8]) -> bool) -> Option<usize> {
    if read_u32(program, 0).ok()? != MAGIC {
        return None;
    }
    let mut position = HEADER_SIZE;
    for _ in 0..read_u32(program, 16).ok()? {
        let command = read_u32(program, position).ok()?;
        let segment = match command {
            SEGMENT => program.get(position + 8..position + 24)?,
            _ => &[],
        };
        let end = segment.iter().position(|byte| *byte == 0);
        if is_wanted(command, &segment[..end.unwrap_or(segment.len())]) {
            return Some(position);
        }
        position += to_usize(read_u32(program, position + 4).ok()?).ok()?;
    }
    None
}

/// Returns the signature of a program, which contains all blobs. `text` is the position and the
/// size of the segment `__TEXT`.
fn signature_blob(
    program: &[u8],
    name: &str,
    text: [u64; 2],
    blobs: &[(u32, Vec<u8>)],
) -> Result<Vec<u8>, SignatureError> {
    let directory = (0, code_directory(program, name, text, blobs)?);
    let count = blobs.len() + 1;
    let mut content = to_u32(count)?.to_be_bytes().to_vec();
    let mut position = 12 + 8 * count;
    for (slot, blob) in [&directory].into_iter().chain(blobs) {
        content.extend_from_slice(&slot.to_be_bytes());
        content.extend_from_slice(&to_u32(position)?.to_be_bytes());
        position += blob.len();
    }
    for (_, blob) in [&directory].into_iter().chain(blobs) {
        content.extend_from_slice(blob);
    }
    blob(SIGNATURE_BLOB, &content)
}

/// Returns the code directory of a program, with the hashes of the program and of the other blobs.
fn code_directory(
    program: &[u8],
    name: &str,
    text: [u64; 2],
    blobs: &[(u32, Vec<u8>)],
) -> Result<Vec<u8>, SignatureError> {
    let blocks = program.chunks(BLOCK_SIZE);
    let first_block_hash = DIRECTORY_SIZE + name.len() + 1 + 32 * to_usize(SLOTS)?;
    let mut content = Vec::new();
    for number in [
        DIRECTORY_VERSION,
        AD_HOC,
        to_u32(first_block_hash)?,
        to_u32(DIRECTORY_SIZE)?,
        SLOTS,
        to_u32(blocks.len())?,
        to_u32(program.len())?,
    ] {
        content.extend_from_slice(&number.to_be_bytes());
    }
    content.extend_from_slice(&HASHES);
    // Fields for libraries, certificates and files of more than 4 GiB.
    content.extend_from_slice(&[0; 24]);
    for number in [text[0], text[1], MAIN_PROGRAM] {
        content.extend_from_slice(&number.to_be_bytes());
    }
    content.extend_from_slice(name.as_bytes());
    content.push(0);
    // The hashes of the other blobs precede those of the blocks, in reverse order.
    for slot in (1..=SLOTS).rev() {
        let found = blobs.iter().find(|(other, _)| *other == slot);
        let hash = found.map_or([0; 32], |(_, blob)| Sha256::digest(blob).into());
        content.extend_from_slice(&hash);
    }
    for block in blocks {
        content.extend_from_slice(&Sha256::digest(block));
    }
    blob(CODE_DIRECTORY_BLOB, &content)
}

/// Returns a blob of a type with this content.
fn blob(kind: u32, content: &[u8]) -> Result<Vec<u8>, SignatureError> {
    let size = to_u32(content.len() + 8)?;
    Ok([&kind.to_be_bytes(), &size.to_be_bytes(), content].concat())
}

/// Returns a dictionary in which one entitlement is true, as DER.
fn entitlements_as_der(entitlement: &str) -> Result<Vec<u8>, SignatureError> {
    let name = der(0x0c, entitlement.as_bytes())?;
    let pair = der(0x30, &[&name[..], &[0x01, 0x01, 0xff]].concat())?;
    let dictionary = der(0xb0, &pair)?;
    // The version of the format is 1.
    der(0x70, &[&[0x02, 0x01, 0x01], &dictionary[..]].concat())
}

/// Returns a DER value with a content of less than 128 bytes.
fn der(tag: u8, content: &[u8]) -> Result<Vec<u8>, SignatureError> {
    let size = u8::try_from(content.len()).ok().filter(|size| *size < 128);
    let size = size.ok_or(SignatureError::Format("entitlements"))?;
    Ok([&[tag, size], content].concat())
}

/// Reads a number of the program.
fn read_u32(program: &[u8], position: usize) -> Result<u32, SignatureError> {
    let bytes = program.get(position..).and_then(<[u8]>::first_chunk);
    let bytes = bytes.ok_or(SignatureError::Format("header"))?;
    Ok(u32::from_le_bytes(*bytes))
}

/// Reads a large number of the program.
fn read_u64(program: &[u8], position: usize) -> Result<u64, SignatureError> {
    let bytes = program.get(position..).and_then(<[u8]>::first_chunk);
    let bytes = bytes.ok_or(SignatureError::Format("header"))?;
    Ok(u64::from_le_bytes(*bytes))
}

/// Replaces bytes of the program.
fn write(program: &mut [u8], position: usize, bytes: &[u8]) -> Result<(), SignatureError> {
    let place = program.get_mut(position..position + bytes.len());
    let place = place.ok_or(SignatureError::Format("header"))?;
    place.copy_from_slice(bytes);
    Ok(())
}

/// Converts a size to the type that the signature uses.
fn to_u32(size: usize) -> Result<u32, SignatureError> {
    u32::try_from(size).map_err(|_| SignatureError::Format("size"))
}

/// Converts a size of the program.
fn to_usize(size: u32) -> Result<usize, SignatureError> {
    usize::try_from(size).map_err(|_| SignatureError::Format("size"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_and_the_der_contain_the_same_entitlement() {
        assert_eq!(ENTITLEMENTS.matches("<key>").count(), 1);
        let text = format!("<key>{HYPERVISOR}</key>\n\t<true/>");
        assert!(ENTITLEMENTS.contains(&text), "{ENTITLEMENTS}");
        let der = entitlements_as_der("ab").unwrap();
        let expected = b"\x70\x0e\x02\x01\x01\xb0\x09\x30\x07\x0c\x02ab\x01\x01\xff";
        assert_eq!(der, expected);
    }

    #[test]
    fn a_file_without_a_signature_is_an_error() {
        let mut header = vec![0; HEADER_SIZE];
        header[..4].copy_from_slice(&MAGIC.to_le_bytes());
        for program in [Vec::new(), b"\x7fELF".to_vec(), header.clone()] {
            with_signature(program, "kiln").unwrap_err();
        }
        // The file ends before its load commands.
        header[16] = 200;
        with_signature(header, "kiln").unwrap_err();
    }

    /// The program of this test has a signature of the linker.
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_accepts_the_signature() {
        use std::env;
        use std::process::Command;

        use kiln_test_files::TestDirectory;

        let directory = TestDirectory::new("signature");
        let program = directory.join("program");
        fs::copy(env::current_exe().unwrap(), &program).unwrap();
        // The second signature replaces the first one.
        for name in ["first", "second"] {
            sign(&program, name).unwrap();
        }
        let output = |command: &mut Command| {
            let output = command.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            [output.stdout, output.stderr].concat()
        };
        let mut check = Command::new("codesign");
        output(check.args(["--verify", "--strict"]).arg(&program));
        let mut show = Command::new("codesign");
        let shown = output(show.args(["-dv", "--entitlements", "-"]).arg(&program));
        let shown = String::from_utf8_lossy(&shown);
        for text in ["Identifier=second", "(adhoc)", HYPERVISOR] {
            assert!(shown.contains(text), "{shown}");
        }
        output(Command::new(&program).arg("--list"));
    }
}
