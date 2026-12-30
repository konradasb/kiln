//! A comparison of arbitrary chains of qcow2 images with an array in memory.

use kiln_test_files::unlinked_file;
use proptest::prelude::*;

use super::*;
use crate::writer::{Cluster, Qcow2Settings, Qcow2Writer};
use crate::{BlockCache, Place};

/// The maximum number of sectors of a disk.
const MAX_SECTORS: u64 = 600;

/// A cluster of an image.
#[derive(Clone, Debug)]
struct ArbitraryCluster {
    /// The position in the disk, which is reduced to the size of the disk.
    index: u64,
    /// The kind of the cluster.
    kind: u8,
    /// The subclusters that are allocated.
    allocated: u32,
    /// The subclusters that contain zeros.
    zeros: u32,
    /// The seed of the content.
    seed: u64,
}

/// An image of a chain.
#[derive(Clone, Debug)]
struct ArbitraryImage {
    /// The settings, without the backing file.
    settings: Qcow2Settings,
    /// The clusters in the order in which they are written.
    clusters: Vec<ArbitraryCluster>,
}

prop_compose! {
    fn arbitrary_cluster()(
        index in any::<u64>(),
        kind in 0..4_u8,
        allocated in any::<u32>(),
        zeros in any::<u32>(),
        seed in any::<u64>(),
    ) -> ArbitraryCluster {
        ArbitraryCluster { index, kind, allocated, zeros, seed }
    }
}

prop_compose! {
    fn arbitrary_image()(
        version in 2..=3_u32,
        cluster_bits in 9..=16_u32,
        sector_count in 1..MAX_SECTORS,
        has_subclusters in any::<bool>(),
        uses_zstd in any::<bool>(),
        clusters in prop::collection::vec(arbitrary_cluster(), 0..40),
    ) -> ArbitraryImage {
        ArbitraryImage {
            settings: Qcow2Settings {
                version,
                cluster_bits,
                size: sector_count * 512,
                has_subclusters: has_subclusters && version == 3 && cluster_bits >= 14,
                uses_zstd: uses_zstd && version == 3,
                ..Qcow2Settings::default()
            },
            clusters,
        }
    }
}

impl ArbitraryImage {
    /// Writes the image, and applies it to the content of the disk below.
    fn write(&self, below: &mut Vec<u8>) -> File {
        let file = unlinked_file(b"");
        let mut writer = Qcow2Writer::new(&file, None, self.settings.clone());
        let size = 1_usize << self.settings.cluster_bits;
        let disk_size = usize::try_from(self.settings.size).unwrap();
        below.resize(disk_size, 0);
        below.resize(disk_size.next_multiple_of(size), 0);
        let count = u64::try_from(below.len() / size).unwrap();
        let mut disk = below.clone();
        for cluster in &self.clusters {
            let index = cluster.index % count;
            let start = usize::try_from(index).unwrap() * size;
            let content = pattern(cluster.seed, size);
            let target = &mut disk[start..start + size];
            let written = match cluster.kind {
                0 if self.settings.version == 3 => {
                    target.fill(0);
                    Cluster::Zeros
                }
                1 => {
                    target.copy_from_slice(&content);
                    Cluster::Compressed(&content)
                }
                2 if self.settings.has_subclusters => {
                    let zeros = cluster.zeros & !cluster.allocated;
                    target.copy_from_slice(&below[start..start + size]);
                    for (number, part) in target.chunks_mut(size / 32).enumerate() {
                        if cluster.allocated >> number & 1 != 0 {
                            let start = number * size / 32;
                            part.copy_from_slice(&content[start..start + size / 32]);
                        } else if zeros >> number & 1 != 0 {
                            part.fill(0);
                        }
                    }
                    Cluster::Divided {
                        content: &content,
                        allocated: cluster.allocated,
                        zeros,
                    }
                }
                _ => {
                    target.copy_from_slice(&content);
                    Cluster::Data(&content)
                }
            };
            writer.write(index, written).unwrap();
        }
        writer.finish().unwrap();
        disk.truncate(disk_size);
        *below = disk;
        file
    }
}

/// Reads sectors like a device.
fn read(map: &ImageMap, files: &[&File], cache: &mut BlockCache, start: u64, end: u64) -> Vec<u8> {
    let mut content = Vec::new();
    let mut next = start;
    while next < end {
        let run = map.run(next..end);
        assert!(run.end > next && run.end <= end);
        let size = usize::try_from(run.end - next).unwrap() * 512;
        match run.place {
            Place::Zeros => content.resize(content.len() + size, 0),
            Place::File { file, position } => {
                let mut part = vec![0; size];
                files[file].read_exact_at(&mut part, position).unwrap();
                content.extend(part);
            }
            Place::Block(index) => {
                let offset = map.block(index).unwrap().offset_of(next);
                let block = cache.content(map, index, |block, stored| {
                    files[block.file()].read_exact_at(stored, block.position())
                });
                content.extend(&block.unwrap()[offset..offset + size]);
            }
        }
        next = run.end;
    }
    content
}

proptest! {
    #[test]
    fn a_chain_has_the_content_of_its_images(
        base in prop::option::of(0..400_000_usize),
        mut images in prop::collection::vec(arbitrary_image(), 1..4),
        ranges in prop::collection::vec((0..MAX_SECTORS, 0..MAX_SECTORS), 0..10),
    ) {
        let mut disk = pattern(0, base.unwrap_or(0));
        let base = base.map(|_| unlinked_file(&disk));
        let mut files: Vec<File> = base.into_iter().collect();
        let mut format = "raw";
        for image in &mut images {
            image.settings.backing = files.len().checked_sub(1).map(|number| {
                (format!("file{number}"), format.to_owned())
            });
            files.push(image.write(&mut disk));
            format = "qcow2";
        }
        let top = files.pop().unwrap();
        let names: Vec<_> = (0..files.len()).map(|number| format!("file{number}")).collect();
        let referenced: Vec<_> = names.iter().map(String::as_str).zip(&files).collect();
        let map = read_map(ImageFormat::Qcow2, &top, &referenced).unwrap();
        prop_assert!(converted(&map, &top, &referenced).unwrap() == disk);
        let files: Vec<&File> = [&top].into_iter().chain(&files).collect();
        let mut cache = BlockCache::default();
        for (start, end) in ranges {
            let end = end.min(map.sector_count());
            if start < end {
                let bytes = usize::try_from(start).unwrap() * 512..usize::try_from(end).unwrap() * 512;
                prop_assert!(read(&map, &files, &mut cache, start, end) == disk[bytes]);
            }
        }
    }
}
