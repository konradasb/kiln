//! An overlay for the proofs of the disk device.

use super::*;

impl Overlay {
    /// Returns an empty overlay with any valid layout, above a base of any size that is not larger.
    #[must_use]
    pub fn with_any_layout() -> Self {
        let layout = Layout::with_data_at(kani::any(), kani::any());
        // `Overlay::open` refuses all other layouts.
        kani::assume(layout.is_some());
        let layout = layout.unwrap();
        // `Overlay::open` ensures that a disk is not smaller than its base.
        let base_sector_count = kani::any_where(|count| *count <= layout.sector_count());
        let identity = Identity {
            base_sector_count,
            id: ContentId::BASE,
            below: ContentId::BASE,
        };
        Self {
            size: OverlaySize::new(layout, identity),
            layers: Layers::none(base_sector_count),
            map: SectorMap::default(),
            committer: Committer::default(),
            changes: None,
        }
    }

    /// Returns the first position behind the data.
    #[must_use]
    pub fn file_size(&self) -> u64 {
        self.size.layout().file_size()
    }

    /// Returns the position of the first sector.
    #[must_use]
    pub fn data_start(&self) -> u64 {
        self.size.layout().data_start()
    }
}
