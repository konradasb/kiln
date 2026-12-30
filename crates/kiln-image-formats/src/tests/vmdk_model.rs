//! A comparison of arbitrary VMDK images with an array in memory.

use kiln_test_files::unlinked_file;
use proptest::prelude::*;

use super::*;
use crate::writer::{VmdkGrain, VmdkSettings, vmdk_descriptor, write_vmdk_extent};

/// An extent.
#[derive(Clone, Debug)]
struct ArbitraryExtent {
    /// The number of sectors.
    sector_count: u64,
    /// Whether the extent is flat, and otherwise the exponent of the grain size in sectors.
    grain_bits: Option<u32>,
    /// Whether the grains are compressed.
    is_compressed: bool,
    /// The grains with their index and their seed, or none for zeros.
    grains: Vec<(u64, Option<u64>)>,
}

prop_compose! {
    fn arbitrary_extent()(
        sector_count in 1..2000_u64,
        grain_bits in prop::option::of(0..8_u32),
        is_compressed in any::<bool>(),
        grains in prop::collection::vec((any::<u64>(), prop::option::weighted(0.9, any::<u64>())), 0..30),
    ) -> ArbitraryExtent {
        ArbitraryExtent { sector_count, grain_bits, is_compressed, grains }
    }
}

impl ArbitraryExtent {
    /// Writes the extent, and adds its content to the disk. `descriptor` belongs to a whole image.
    fn write(&self, disk: &mut Vec<u8>, descriptor: Option<String>) -> File {
        let size = usize::try_from(self.sector_count).unwrap() * 512;
        let Some(grain_bits) = self.grain_bits else {
            let content = pattern(self.sector_count, size);
            disk.extend(&content);
            return unlinked_file(&content);
        };
        let grain_size = 512_usize << grain_bits;
        let mut content = vec![0; size.next_multiple_of(grain_size)];
        let count = self.sector_count.div_ceil(1 << grain_bits);
        let written: Vec<_> = self
            .grains
            .iter()
            .map(|(index, seed)| (index % count, seed.map(|seed| pattern(seed, grain_size))))
            .collect();
        for (index, grain) in &written {
            let start = usize::try_from(*index).unwrap() * grain_size;
            let target = &mut content[start..start + grain_size];
            match grain {
                Some(grain) => target.copy_from_slice(grain),
                None => target.fill(0),
            }
        }
        disk.extend(&content[..size]);
        let grains: Vec<_> = written
            .iter()
            .map(|(index, content)| VmdkGrain {
                index: *index,
                content: content.as_deref(),
            })
            .collect();
        let settings = VmdkSettings {
            sector_count: self.sector_count,
            grain_size: 1 << grain_bits,
            is_compressed: self.is_compressed,
            descriptor,
        };
        let file = unlinked_file(b"");
        write_vmdk_extent(&file, &settings, &grains).unwrap();
        file
    }
}

proptest! {
    #[test]
    fn a_vmdk_image_has_the_content_of_its_extents(
        extents in prop::collection::vec(arbitrary_extent(), 0..5),
    ) {
        let mut disk = Vec::new();
        let files: Vec<_> = extents.iter().map(|extent| extent.write(&mut disk, None)).collect();
        let names: Vec<_> = (0..files.len()).map(|number| format!("extent{number}")).collect();
        let lines: Vec<_> = extents
            .iter()
            .zip(&names)
            .map(|(extent, name)| {
                let kind = if extent.grain_bits.is_some() { "SPARSE" } else { "FLAT" };
                format!("RW {} {kind} \"{name}\"", extent.sector_count)
            })
            .collect();
        let image = unlinked_file(vmdk_descriptor("twoGbMaxExtentSparse", &lines).as_bytes());
        let referenced: Vec<_> = names.iter().map(String::as_str).zip(&files).collect();
        prop_assert!(content_of(ImageFormat::Vmdk, &image, &referenced) == disk);
    }

    #[test]
    fn a_vmdk_image_can_be_a_single_file(extent in arbitrary_extent()) {
        let extent = ArbitraryExtent {
            grain_bits: extent.grain_bits.or(Some(3)),
            ..extent
        };
        let line = format!("RW {} SPARSE \"image\"", extent.sector_count);
        let mut disk = Vec::new();
        let descriptor = vmdk_descriptor("monolithicSparse", &[line]);
        let image = extent.write(&mut disk, Some(descriptor));
        prop_assert!(content_of(ImageFormat::Vmdk, &image, &[]) == disk);
    }
}
