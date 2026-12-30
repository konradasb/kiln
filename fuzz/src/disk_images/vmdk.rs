//! VMDK images.

use std::os::unix::fs::FileExt;

use arbitrary::Arbitrary;
use kiln_image_formats::ImageFormat;
use kiln_image_formats::writer::{VmdkGrain, VmdkSettings, vmdk_descriptor, write_vmdk_extent};
use kiln_test_files::TestDirectory;

use super::{Changes, REFERENCED, check, create};

/// The types of images.
const TYPES: [&str; 3] = [
    "monolithicSparse",
    "streamOptimized",
    "twoGbMaxExtentSparse",
];

/// The types of extents.
const EXTENTS: [&str; 4] = ["FLAT", "SPARSE", "ZERO", "VMFS"];

/// A VMDK image: a sparse extent, which is the whole image or has a descriptor in another file.
#[derive(Arbitrary, Debug)]
struct VmdkInput<'data> {
    /// The size of the sparse extent in sectors.
    sector_count: u16,
    /// The exponent of the grain size in sectors.
    grain_bits: u8,
    /// Whether the grains are compressed.
    is_compressed: bool,
    /// The grains: their index and their content, or none for zeros.
    grains: Vec<(u16, Option<u8>)>,
    /// The modifications of the sparse extent.
    changes: Changes<'data>,
    /// The lines of a separate descriptor: their number of sectors, type and first sector.
    extents: Option<Vec<(u32, u8, Option<u32>)>>,
    /// The modifications of the descriptor.
    descriptor_changes: Vec<(u16, &'data [u8])>,
}

/// Reads an arbitrary VMDK image.
pub fn vmdk(data: &[u8]) {
    let Some(input) = crate::input::<VmdkInput<'_>>(data) else {
        return;
    };
    let kind = TYPES[usize::from(input.grain_bits >> 4) % TYPES.len()];
    let line = format!("RW {} SPARSE \"image\"", input.sector_count);
    let settings = VmdkSettings {
        sector_count: input.sector_count.into(),
        grain_size: 1 << (input.grain_bits % 8),
        is_compressed: input.is_compressed,
        descriptor: input
            .extents
            .is_none()
            .then(|| vmdk_descriptor(kind, &[line])),
    };
    let grain_count = settings.sector_count.div_ceil(settings.grain_size);
    let size = usize::try_from(settings.grain_size * 512).unwrap();
    let contents: Vec<_> = (0..=u8::MAX).map(|byte| vec![byte; size]).collect();
    let grains: Vec<_> = input
        .grains
        .iter()
        .filter(|_| grain_count > 0)
        .map(|(index, byte)| VmdkGrain {
            index: u64::from(*index) % grain_count,
            content: byte.map(|byte| &*contents[usize::from(byte)]),
        })
        .collect();
    let directory = TestDirectory::new("fuzz");
    let extent = create(&directory.join("extent"));
    write_vmdk_extent(&extent, &settings, &grains).unwrap();
    input.changes.apply(&extent);
    let Some(extents) = &input.extents else {
        return check(ImageFormat::Vmdk, [&extent, &extent], false);
    };
    let lines: Vec<_> = extents
        .iter()
        .map(|(count, kind, first_sector)| {
            let kind = EXTENTS[usize::from(*kind) % EXTENTS.len()];
            match (kind, first_sector) {
                ("ZERO", _) => format!("RW {count} ZERO"),
                (_, None) => format!("RW {count} {kind} \"{REFERENCED}\""),
                (_, Some(first)) => format!("RW {count} {kind} \"{REFERENCED}\" {first}"),
            }
        })
        .collect();
    let descriptor = create(&directory.join("descriptor"));
    let text = vmdk_descriptor(kind, &lines);
    descriptor.write_all_at(text.as_bytes(), 0).unwrap();
    for (position, bytes) in &input.descriptor_changes {
        descriptor.write_all_at(bytes, (*position).into()).unwrap();
    }
    check(ImageFormat::Vmdk, [&descriptor, &extent], true);
}
