//! The creation of the RAM of a guest from a layout.

use std::io;
use std::sync::{Arc, OnceLock};

use kiln_units::ByteSize;

use super::attached_files::AttachedFiles;
use super::content::Content;
use super::file_sizes::FileSizes;
use super::{GuestMemory, Region, Shared};
use crate::mapping::{Mapping, Pages, Source};
use crate::plugged_blocks::PluggedBlocks;
use crate::written_pages::PAGE;
use crate::{Backing, MemoryError, PluggableRange, RamRange};

impl GuestMemory {
    /// Creates RAM with this layout. The ranges must be in ascending order with a gap between any
    /// two.
    ///
    /// # Errors
    ///
    /// Fails if the layout is invalid, or if the host cannot provide the memory.
    pub fn new(layout: &[RamRange], backing: Backing) -> Result<Self, MemoryError> {
        Self::with_pluggable(layout, None, backing)
    }

    /// Like [`Self::new`], with an additional range at the end for memory hotplug. The range is
    /// empty until blocks are plugged ([`Self::plug`]).
    ///
    /// # Errors
    ///
    /// Fails if the layout is invalid, or if the host cannot provide the memory.
    pub fn with_pluggable(
        layout: &[RamRange],
        pluggable: Option<PluggableRange>,
        backing: Backing,
    ) -> Result<Self, MemoryError> {
        let memory = Self::without_advice(layout, pluggable, backing)?;
        memory.advise()?;
        Ok(memory)
    }

    /// Like [`Self::with_pluggable`], but the kernel does not know yet how the memory will be used.
    /// [`Self::advise`] must follow before the first access. The caller can thereby answer a client
    /// in between.
    ///
    /// # Errors
    ///
    /// Fails if the layout is invalid, or if the host cannot provide the memory.
    pub fn without_advice(
        layout: &[RamRange],
        pluggable: Option<PluggableRange>,
        backing: Backing,
    ) -> Result<Self, MemoryError> {
        if let Some(PluggableRange { range, .. }) = pluggable.filter(|range| !range.is_valid()) {
            return Err(MemoryError::InvalidLayout { range });
        }
        let mut layout: Vec<_> = layout.iter().map(|range| (*range, None)).collect();
        layout.extend(pluggable.map(|range| (range.range, Some(PluggedBlocks::none_of(&range)))));
        let size = check_layout(layout.iter().map(|(range, _)| range))?;
        let stays_here = matches!(backing, Backing::Staging);
        let pages = backing.pages();
        let file = backing.into_file(size)?;
        let mut regions = Vec::with_capacity(layout.len());
        let mut offset = 0;
        for (range, plugged) in layout {
            let source = match &file {
                Some(file) => Source::File {
                    file,
                    offset,
                    pages,
                },
                None => Source::Private(pages),
            };
            let region = Region::map(range, plugged, source, size)?;
            if stays_here {
                let kept = region.mapping.keep_from_forks();
                kept.map_err(|source| not_mapped(range, source))?;
            }
            regions.push(region);
            // `check_layout` added up the same sizes without an overflow.
            offset = offset.saturating_add(range.size.as_u64());
        }
        Ok(Self {
            shared: Arc::new(Shared {
                regions,
                files: AttachedFiles::default(),
                present: OnceLock::new(),
                file,
                content: Content::default(),
                sizes: FileSizes::default(),
                stays_here,
                write_log: OnceLock::new(),
            }),
        })
    }

    /// Requests the page size of the memory from the kernel, and excludes the memory from core
    /// dumps, because it is confidential.
    ///
    /// # Errors
    ///
    /// Fails if the host refuses the operation.
    pub fn advise(&self) -> Result<(), MemoryError> {
        self.shared.regions.iter().try_for_each(|region| {
            region.mapping.advise().map_err(|source| MemoryError::Host {
                action: "exclude from core dumps",
                size: region.range.size,
                source,
            })
        })
    }
}

impl Region {
    /// Maps the memory of a region. `total` is the size of all regions.
    fn map(
        range: RamRange,
        plugged: Option<PluggedBlocks>,
        source: Source<'_>,
        total: ByteSize,
    ) -> Result<Self, MemoryError> {
        let mapping = Mapping::new(source, range.size).map_err(|error| match source {
            Source::Private(Pages::Reserved(page))
            | Source::File {
                pages: Pages::Reserved(page),
                ..
            } if error.kind() == io::ErrorKind::OutOfMemory => MemoryError::TooFewReservedPages {
                size: total,
                page_size: page.size(),
                source: error,
            },
            _ => not_mapped(range, error),
        })?;
        Ok(Self {
            range,
            mapping,
            written: OnceLock::new(),
            plugged,
        })
    }
}

/// Returns the error for a region that the host cannot map.
fn not_mapped(range: RamRange, source: io::Error) -> MemoryError {
    MemoryError::Host {
        action: "map",
        size: range.size,
        source,
    }
}

/// Checks a layout, and returns its total size.
pub(super) fn check_layout<'a>(
    layout: impl Iterator<Item = &'a RamRange>,
) -> Result<ByteSize, MemoryError> {
    let mut total = ByteSize::ZERO;
    let mut previous_end = None;
    for range in layout {
        let invalid = || MemoryError::InvalidLayout { range: *range };
        let is_whole_pages = range.size > ByteSize::ZERO
            && range.size.is_multiple_of(PAGE)
            && range.start.is_aligned_to(PAGE);
        if !is_whole_pages || previous_end.is_some_and(|end| range.start <= end) {
            return Err(invalid());
        }
        previous_end = Some(range.start.checked_add(range.size).ok_or_else(invalid)?);
        total = total.checked_add(range.size).ok_or_else(invalid)?;
    }
    Ok(total)
}
