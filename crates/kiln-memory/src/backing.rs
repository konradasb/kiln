//! Sources of the host memory for guest RAM.

use std::fs::File;
use std::io;

use kiln_units::ByteSize;
use rustix::fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create};

use crate::MemoryError;
use crate::mapping::Pages;

/// The source of the host memory for guest RAM.
#[derive(Debug)]
pub enum Backing {
    /// New private memory. This is the fastest source, because Linux backs it with huge pages
    /// unless the host configuration disables them.
    Private,
    /// New private memory that consists only of pages of 4 KiB.
    SmallPages,
    /// New private memory from the huge pages that the host has reserved for such requests. The
    /// kernel sets the pages for the whole memory aside at once.
    ReservedPages(ReservedPageSize),
    /// New private memory from which pages are moved into the memory of a guest. Forked processes
    /// do not inherit it, because Linux cannot move a page that two processes share. They must
    /// neither access nor drop it.
    Staging,
    /// New memory in a file that other processes can receive. With the default configuration of
    /// Linux, it has no huge pages.
    Memfd,
    /// Like [`Self::Memfd`], but without huge pages in any configuration.
    MemfdOfSmallPages,
    /// Like [`Self::ReservedPages`], in a file that other processes can receive.
    MemfdOfReservedPages(ReservedPageSize),
    /// The start of an existing file, which must not shrink while the guest runs: the kernel kills
    /// Kiln when the guest accesses a truncated page.
    File(File),
}

/// The size of a reserved huge page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReservedPageSize {
    /// 2 MiB.
    TwoMebibytes,
    /// 1 GiB.
    OneGibibyte,
}

impl ReservedPageSize {
    /// Returns the size.
    #[must_use]
    pub fn size(self) -> ByteSize {
        match self {
            Self::TwoMebibytes => ByteSize::from_mib(2),
            Self::OneGibibyte => ByteSize::from_gib(1),
        }
    }
}

impl Backing {
    /// Returns the pages of the memory.
    pub(crate) fn pages(&self) -> Pages {
        match self {
            Self::SmallPages | Self::MemfdOfSmallPages => Pages::Small,
            Self::ReservedPages(size) | Self::MemfdOfReservedPages(size) => Pages::Reserved(*size),
            Self::Private | Self::Staging | Self::Memfd | Self::File(_) => Pages::Transparent,
        }
    }

    /// Returns the file of at least `size` that contains the memory, or `None` for private memory.
    pub(crate) fn into_file(self, size: ByteSize) -> Result<Option<File>, MemoryError> {
        let pages = self.pages();
        match self {
            Self::Private | Self::SmallPages | Self::ReservedPages(_) | Self::Staging => Ok(None),
            Self::Memfd | Self::MemfdOfSmallPages | Self::MemfdOfReservedPages(_) => {
                let file = create_memfd("kiln-guest-memory", size, pages);
                file.map(Some).map_err(|source| MemoryError::Host {
                    action: "allocate",
                    size,
                    source,
                })
            }
            Self::File(file) => {
                let metadata = file.metadata().map_err(|source| MemoryError::Host {
                    action: "query the file size for",
                    size,
                    source,
                })?;
                let actual = ByteSize::from_bytes(metadata.len());
                if actual < size {
                    return Err(MemoryError::FileTooSmall {
                        actual,
                        needed: size,
                    });
                }
                Ok(Some(file))
            }
        }
    }
}

/// Creates a memfd with a sealed size, so that no process with access to it can cause a fault in
/// another.
pub(crate) fn create_memfd(name: &str, size: ByteSize, pages: Pages) -> io::Result<File> {
    let pages = match pages {
        Pages::Transparent | Pages::Small => MemfdFlags::empty(),
        Pages::Reserved(ReservedPageSize::TwoMebibytes) => {
            MemfdFlags::HUGETLB | MemfdFlags::HUGE_2MB
        }
        Pages::Reserved(ReservedPageSize::OneGibibyte) => {
            MemfdFlags::HUGETLB | MemfdFlags::HUGE_1GB
        }
    };
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING | pages;
    let file = File::from(memfd_create(name, flags)?);
    file.set_len(size.as_u64())?;
    fcntl_add_seals(&file, SealFlags::GROW | SealFlags::SHRINK)?;
    Ok(file)
}
