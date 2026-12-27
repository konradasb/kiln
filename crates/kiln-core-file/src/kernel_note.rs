//! The description of a Linux kernel in its memory (`VMCOREINFO`).
//!
//! Debuggers need the version of the kernel, the random offset of its addresses and the location of
//! its page tables. Linux writes them at boot to a buffer at the start of a page, as an ELF note.
//! The physical address of this buffer is known only to the guest, so Kiln searches the memory.

use crate::note::KERNEL_NOTE_NAME;

/// The size of the start of a page that [`kernel_note`] needs. The description itself has less than
/// one page of 4 KiB.
pub const KERNEL_NOTE_SIZE: usize = KERNEL_NOTE_START + 4096;

/// The size of the fields before the name: the sizes of the name and the contents, and the type.
const FIELDS_SIZE: usize = 12;

/// The start of the contents: the version of the kernel.
const CONTENTS_START: &[u8] = b"OSRELEASE=";

/// The size of the start of a page that [`may_be_kernel_note`] needs.
pub const KERNEL_NOTE_START: usize = 24;

/// Returns whether a page with this start may contain the note. Almost all pages can be skipped
/// after this check.
#[must_use]
pub fn may_be_kernel_note(start: &[u8; KERNEL_NOTE_START]) -> bool {
    start
        .get(FIELDS_SIZE..)
        .is_some_and(|name| name.starts_with(KERNEL_NOTE_NAME))
}

/// Returns the release of the kernel in the contents of the note, such as `6.18.53`.
///
/// Returns `None` for a release with unusual characters, because the guest controls the text and it
/// may be shown on a terminal.
#[must_use]
pub fn kernel_release(contents: &[u8]) -> Option<String> {
    /// The maximum length in Linux.
    const MAX_LENGTH: usize = 64;
    let release = contents.strip_prefix(CONTENTS_START)?;
    let release = release.split(|byte| *byte == b'\n').next()?;
    let is_usual = !release.is_empty()
        && release.len() <= MAX_LENGTH
        && release.iter().all(u8::is_ascii_graphic);
    is_usual.then(|| String::from_utf8_lossy(release).into_owned())
}

/// Returns the contents of the note, if `page` begins with one. `page` can be longer than a page.
///
/// The guest controls the memory, so a guest can write a wrong description. It affects only the
/// debugger of this guest.
#[must_use]
pub fn kernel_note(page: &[u8]) -> Option<&[u8]> {
    let (fields, rest) = page.split_at_checked(FIELDS_SIZE)?;
    let number_at = |offset: usize| -> Option<usize> {
        let bytes = fields.get(offset..)?.first_chunk()?;
        usize::try_from(u32::from_le_bytes(*bytes)).ok()
    };
    if number_at(0)? != KERNEL_NOTE_NAME.len() {
        return None;
    }
    let contents = rest.strip_prefix(KERNEL_NOTE_NAME)?;
    // The contents begin at a multiple of 4 bytes.
    let padding = KERNEL_NOTE_NAME.len().next_multiple_of(4) - KERNEL_NOTE_NAME.len();
    let contents = contents.get(padding..)?.get(..number_at(4)?)?;
    contents.starts_with(CONTENTS_START).then_some(contents)
}
