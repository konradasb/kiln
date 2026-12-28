//! Parser for unified kernel images.
//!
//! A unified kernel image is an EFI program that contains a kernel, an initramfs and a kernel
//! command line in its sections. UEFI firmware starts the program, which then starts the kernel.
//! Kiln has no firmware in a direct boot, so its boot loader needs the sections themselves.
//! [`UnifiedKernel::find`] locates them.
//!
//! The files are untrusted. The parser reads only the headers and the command line, whose size is
//! limited, and returns all other content as a [`FilePart`] within the bounds of the file.
#![forbid(unsafe_code)]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod file_part;
#[cfg(any(test, feature = "files"))]
pub mod files;
mod section_table;

#[cfg(test)]
mod tests;

use std::io::{self, Read};

use kiln_units::ByteSize;
use thiserror::Error;

pub use file_part::FilePart;

use section_table::{Section, SectionTable};

/// The maximum size of the section with the command line. Linux reads at most 2 KiB on x86-64 and
/// aarch64.
const ARGUMENTS_LIMIT: ByteSize = ByteSize::from_kib(64);

/// The section that starts a profile, a variant of the image with sections of its own.
const PROFILE: [u8; 8] = *b".profile";

/// Reasons why a unified kernel image cannot be used.
#[derive(Debug, Error)]
pub enum UnifiedKernelError {
    /// The file could not be read.
    #[error("cannot read the unified kernel image: {source}")]
    Read {
        /// The I/O error.
        #[from]
        source: io::Error,
    },
    /// The file violates the rules of its format.
    #[error("the unified kernel image is invalid: {problem}")]
    Invalid {
        /// The violated rule.
        problem: &'static str,
    },
}

/// The relevant sections of a unified kernel image.
#[derive(Clone, Copy, Debug)]
pub struct UnifiedKernel<'file> {
    /// The section `.linux`.
    kernel: FilePart<'file>,
    /// The section `.initrd`, if it is not empty.
    initramfs: Option<FilePart<'file>>,
    /// The section `.cmdline`, if it is not empty.
    arguments: Option<FilePart<'file>>,
}

/// The first section of each kind in a part of the section table.
#[derive(Default)]
struct Selection {
    /// The section `.linux`.
    kernel: Option<Section>,
    /// The section `.initrd`.
    initramfs: Option<Section>,
    /// The section `.cmdline`.
    arguments: Option<Section>,
}

impl Selection {
    /// Adds a section, unless its kind is irrelevant or already present.
    fn add(&mut self, section: Section) {
        let slot = match &section.name {
            b".linux\0\0" => &mut self.kernel,
            b".initrd\0" => &mut self.initramfs,
            b".cmdline" => &mut self.arguments,
            _ => return,
        };
        slot.get_or_insert(section);
    }

    /// Selects the sections of an image. The sections before the first profile belong to all
    /// profiles, unless a profile replaces them. Like `systemd-stub`, this function uses the first
    /// profile.
    fn of(table: SectionTable<'_>) -> io::Result<Self> {
        let (mut shared, mut profile) = (Self::default(), Self::default());
        let mut profiles: u32 = 0;
        for section in table {
            let section = section?;
            if section.name == PROFILE {
                profiles = profiles.saturating_add(1);
            }
            match profiles {
                0 => shared.add(section),
                1 => profile.add(section),
                _ => break,
            }
        }
        Ok(Self {
            kernel: profile.kernel.or(shared.kernel),
            initramfs: profile.initramfs.or(shared.initramfs),
            arguments: profile.arguments.or(shared.arguments),
        })
    }
}

impl<'file> UnifiedKernel<'file> {
    /// Finds the sections of a unified kernel image. Returns `None` if the file is not an EFI
    /// program with a section `.linux`.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or if a relevant section is out of bounds.
    pub fn find(file: FilePart<'file>) -> Result<Option<Self>, UnifiedKernelError> {
        let Some(table) = SectionTable::read(file)? else {
            return Ok(None);
        };
        let sections = Selection::of(table)?;
        let Some(kernel) = sections.kernel else {
            return Ok(None);
        };
        let content = |section: Section, problem| {
            let part = file.part(section.position, section.size);
            part.ok_or(UnifiedKernelError::Invalid { problem })
        };
        let initramfs = sections
            .initramfs
            .map(|section| content(section, "its section `.initrd` is out of bounds"))
            .transpose()?;
        let arguments = sections
            .arguments
            .map(|section| content(section, "its section `.cmdline` is out of bounds"))
            .transpose()?;
        let has_content = |part: &FilePart<'_>| part.size() > ByteSize::ZERO;
        Ok(Some(Self {
            kernel: content(kernel, "its section `.linux` is out of bounds")?,
            initramfs: initramfs.filter(has_content),
            arguments: arguments.filter(has_content),
        }))
    }

    /// Returns the kernel.
    #[must_use]
    pub fn kernel(&self) -> FilePart<'file> {
        self.kernel
    }

    /// Returns the initramfs, if there is one.
    #[must_use]
    pub fn initramfs(&self) -> Option<FilePart<'file>> {
        self.initramfs
    }

    /// Returns whether there is a section with a kernel command line.
    #[must_use]
    pub fn has_arguments(&self) -> bool {
        self.arguments.is_some()
    }

    /// Reads the kernel command line, if there is one. It ends at the first zero byte. Like
    /// `systemd-stub`, this function replaces control characters such as line breaks with spaces.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or if the command line is too long or not valid UTF-8.
    pub fn arguments(&self) -> Result<Option<String>, UnifiedKernelError> {
        let Some(part) = self.arguments else {
            return Ok(None);
        };
        if part.size() > ARGUMENTS_LIMIT {
            return Err(UnifiedKernelError::Invalid {
                problem: "its section `.cmdline` is larger than 64 KiB",
            });
        }
        let mut bytes = vec![0; part.size().as_usize()];
        part.reader().read_exact(&mut bytes)?;
        let text = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
        let text = str::from_utf8(text).map_err(|_| UnifiedKernelError::Invalid {
            problem: "its kernel command line is not valid UTF-8",
        })?;
        let text = text.replace(|character: char| character.is_ascii_control(), " ");
        let text = text.trim_matches(' ');
        Ok((!text.is_empty()).then(|| text.to_owned()))
    }
}
