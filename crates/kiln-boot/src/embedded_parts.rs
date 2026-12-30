//! The initramfs and the command line in the file of a unified kernel image.
//!
//! The caller determines the complete command line, because it also depends on the devices of the
//! VM. [`plan`](crate::plan) uses the initramfs of the file by itself if there is no other one.

use std::fs::File;

use kiln_unified_kernel::{FilePart, UnifiedKernel, UnifiedKernelError};

use crate::{BootError, BootSources};

/// The parts of a kernel file that the boot loader can replace. Only a unified kernel image has
/// any.
#[derive(Clone, Copy, Debug)]
pub struct EmbeddedParts<'file>(Option<UnifiedKernel<'file>>);

impl<'file> EmbeddedParts<'file> {
    /// Finds the parts in the file of a kernel. The format of the kernel itself is not validated.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or if it is an invalid unified kernel image.
    pub fn of(kernel: &'file File) -> Result<Self, BootError> {
        let file = FilePart::whole(kernel).map_err(|source| BootError::ReadKernel { source })?;
        Ok(Self(UnifiedKernel::find(file)?))
    }

    /// Returns whether the file contains an initramfs.
    #[must_use]
    pub fn has_initramfs(&self) -> bool {
        self.initramfs().is_some()
    }

    /// Returns the kernel command line, if the file contains one.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read, or if the command line is too long or not valid UTF-8.
    pub fn arguments(&self) -> Result<Option<String>, BootError> {
        let arguments = self.0.map(|image| image.arguments()).transpose()?;
        Ok(arguments.flatten())
    }

    /// Returns the initramfs.
    fn initramfs(&self) -> Option<FilePart<'file>> {
        self.0.and_then(|image| image.initramfs())
    }
}

/// Returns the initramfs of a guest: the separate file, or the part of the unified kernel image.
pub(crate) fn initramfs<'file>(
    sources: &BootSources<'file>,
) -> Result<Option<FilePart<'file>>, BootError> {
    let Some(file) = sources.initramfs else {
        return Ok(EmbeddedParts::of(sources.kernel)?.initramfs());
    };
    let file = FilePart::whole(file).map_err(|source| BootError::ReadInitramfs { source })?;
    Ok(Some(file))
}

impl From<UnifiedKernelError> for BootError {
    fn from(error: UnifiedKernelError) -> Self {
        match error {
            UnifiedKernelError::Read { source } => Self::ReadKernel { source },
            UnifiedKernelError::Invalid { problem } => Self::InvalidKernel { problem },
        }
    }
}

#[cfg(test)]
mod tests {
    use kiln_test_files::unlinked_file;
    use kiln_unified_kernel::files::efi_program;

    use super::*;

    /// Returns the content of the initramfs that a guest gets.
    fn initramfs_of(kernel: &File, separate: Option<&File>) -> Option<Vec<u8>> {
        let sources = BootSources {
            kernel,
            initramfs: separate,
            arguments: "",
        };
        let part = initramfs(&sources).unwrap()?;
        let mut content = Vec::new();
        std::io::Read::read_to_end(&mut part.reader(), &mut content).unwrap();
        Some(content)
    }

    #[test]
    fn a_separate_initramfs_replaces_the_embedded_one() {
        let kernel = unlinked_file(&efi_program(
            b"MZ",
            &[
                (".linux", b"kernel"),
                (".initrd", b"embedded"),
                (".cmdline", b"quiet\n"),
            ],
        ));
        let parts = EmbeddedParts::of(&kernel).unwrap();
        assert!(parts.has_initramfs());
        assert_eq!(parts.arguments().unwrap().unwrap(), "quiet");
        assert_eq!(initramfs_of(&kernel, None).unwrap(), b"embedded");
        let separate = unlinked_file(b"separate");
        let content = initramfs_of(&kernel, Some(&separate)).unwrap();
        assert_eq!(content, b"separate");
    }

    #[test]
    fn other_kernels_have_no_embedded_parts() {
        let kernel = unlinked_file(&b"\x7fELF".repeat(100));
        let parts = EmbeddedParts::of(&kernel).unwrap();
        assert!(!parts.has_initramfs());
        assert_eq!(parts.arguments().unwrap(), None);
        assert_eq!(initramfs_of(&kernel, None), None);
    }
}
