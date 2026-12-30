//! qcow2 images.

use std::fs::File;

use arbitrary::Arbitrary;
use kiln_image_formats::writer::{Cluster, Qcow2Settings, Qcow2Writer};
use kiln_image_formats::{ImageFormat, SECTOR_SIZE};
use kiln_test_files::TestDirectory;

use super::{Changes, REFERENCED, check, create};

/// A qcow2 image.
#[derive(Arbitrary, Debug)]
struct Qcow2Input<'data> {
    /// Whether the image initially has version 2.
    is_old: bool,
    /// The exponent of the cluster size, relative to the minimum.
    cluster_bits: u8,
    /// The size of the disk.
    size: u32,
    /// Whether the clusters have subclusters.
    has_subclusters: bool,
    /// Whether compressed clusters use zstd.
    uses_zstd: bool,
    /// Whether the image refers to another file, as its backing file or its data file.
    reference: Option<Reference>,
    /// The clusters: their index, their content and their state.
    clusters: Vec<(u8, u8, State)>,
    /// The modifications of the image.
    changes: Changes<'data>,
    /// The modifications of the other file.
    referenced_changes: Changes<'data>,
}

/// The purpose of the other file.
#[derive(Arbitrary, Clone, Copy, Debug, Eq, PartialEq)]
enum Reference {
    /// A raw backing file.
    Raw,
    /// A qcow2 backing file.
    Qcow2,
    /// The file with the clusters.
    Data,
}

/// The state of a cluster.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum State {
    /// The cluster contains zeros.
    Zeros,
    /// The cluster is in the image.
    Data,
    /// The cluster is compressed.
    Compressed,
    /// The cluster has subclusters: those in the image, and those with zeros.
    Divided(u32, u32),
}

/// Reads an arbitrary qcow2 image.
pub fn qcow2(data: &[u8]) {
    let Some(input) = crate::input::<Qcow2Input<'_>>(data) else {
        return;
    };
    let directory = TestDirectory::new("fuzz");
    let image = create(&directory.join("image"));
    let referenced = create(&directory.join(REFERENCED));
    let has_data_file = input.reference == Some(Reference::Data);
    if input.reference == Some(Reference::Qcow2) {
        write_qcow2(&input, None, &referenced, None);
    }
    write_qcow2(
        &input,
        input.reference,
        &image,
        has_data_file.then_some(&referenced),
    );
    input.changes.apply(&image);
    input.referenced_changes.apply(&referenced);
    check(
        ImageFormat::Qcow2,
        [&image, &referenced],
        input.reference.is_some(),
    );
}

/// Writes a valid qcow2 image.
fn write_qcow2(
    input: &Qcow2Input<'_>,
    reference: Option<Reference>,
    image: &File,
    data: Option<&File>,
) {
    let has_subclusters = input.has_subclusters && !input.is_old;
    // A subcluster has at least 512 bytes.
    let (least, count) = if has_subclusters { (14, 4) } else { (9, 9) };
    let cluster_bits = least + u32::from(input.cluster_bits) % count;
    let backing = match reference {
        Some(Reference::Raw) => Some("raw"),
        Some(Reference::Qcow2) => Some("qcow2"),
        Some(Reference::Data) | None => None,
    };
    let settings = Qcow2Settings {
        version: if input.is_old { 2 } else { 3 },
        cluster_bits,
        size: u64::from(input.size) & !(SECTOR_SIZE - 1),
        has_subclusters,
        uses_zstd: input.uses_zstd && !input.is_old,
        backing: backing.map(|format| (REFERENCED.to_owned(), format.to_owned())),
        data_file: data.map(|_| REFERENCED.to_owned()),
    };
    let mut writer = Qcow2Writer::new(image, data, settings);
    for (index, byte, state) in input.clusters.iter().take(20) {
        let content = vec![*byte; 1 << cluster_bits];
        let cluster = match state {
            State::Zeros => Cluster::Zeros,
            State::Divided(allocated, zeros) if has_subclusters => Cluster::Divided {
                content: &content,
                allocated: *allocated,
                zeros: *zeros,
            },
            State::Data | State::Divided(..) => Cluster::Data(&content),
            State::Compressed => Cluster::Compressed(&content),
        };
        writer.write((*index).into(), cluster).unwrap();
    }
    writer.finish().unwrap();
}
