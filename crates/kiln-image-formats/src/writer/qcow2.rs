//! A writer of qcow2 images.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;

use miniz_oxide::deflate::compress_to_vec;
use ruzstd::encoding::{self, CompressionLevel};

/// The settings of an image.
#[derive(Clone, Debug)]
pub struct Qcow2Settings {
    /// The version, 2 or 3.
    pub version: u32,
    /// The exponent of the cluster size.
    pub cluster_bits: u32,
    /// The size of the disk in bytes.
    pub size: u64,
    /// Whether the clusters are divided into subclusters.
    pub has_subclusters: bool,
    /// Whether compressed clusters use zstd in place of deflate.
    pub uses_zstd: bool,
    /// The name and the format of the backing file.
    pub backing: Option<(String, String)>,
    /// The name of the file that contains the clusters, if they are not in the image.
    pub data_file: Option<String>,
}

/// The content of a cluster.
#[derive(Clone, Copy, Debug)]
pub enum Cluster<'content> {
    /// The cluster contains zeros.
    Zeros,
    /// The cluster has this content.
    Data(&'content [u8]),
    /// The cluster has this content, and is compressed.
    Compressed(&'content [u8]),
    /// The cluster is divided into subclusters.
    Divided {
        /// The content of all subclusters.
        content: &'content [u8],
        /// A bit for each subcluster that is in the image.
        allocated: u32,
        /// A bit for each subcluster that contains zeros.
        zeros: u32,
    },
}

/// Writes an image.
#[derive(Debug)]
pub struct Qcow2Writer<'file> {
    /// The image.
    image: &'file File,
    /// The file for the clusters, if they are not in the image.
    data: Option<&'file File>,
    /// The settings.
    settings: Qcow2Settings,
    /// The level 2 entries by the index of their cluster.
    entries: BTreeMap<u64, (u64, u64)>,
    /// The end of the last cluster.
    end: u64,
}

impl Default for Qcow2Settings {
    fn default() -> Self {
        Self {
            version: 3,
            cluster_bits: 16,
            size: 0,
            has_subclusters: false,
            uses_zstd: false,
            backing: None,
            data_file: None,
        }
    }
}

impl<'file> Qcow2Writer<'file> {
    /// Returns a writer for an empty file. `data` is the external data file of the settings.
    #[must_use]
    pub fn new(image: &'file File, data: Option<&'file File>, settings: Qcow2Settings) -> Self {
        let end = if data.is_some() {
            0
        } else {
            1 << settings.cluster_bits
        };
        Self {
            image,
            data,
            settings,
            entries: BTreeMap::new(),
            end,
        }
    }

    /// Writes the cluster with this index behind the other clusters, or replaces it.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written.
    pub fn write(&mut self, index: u64, cluster: Cluster<'_>) -> io::Result<()> {
        /// The flag of a cluster that only this image uses.
        const IS_UNSHARED: u64 = 1 << 63;
        let entry = match cluster {
            Cluster::Zeros if self.settings.has_subclusters => (0, u64::from(u32::MAX) << 32),
            Cluster::Zeros => (1, 0),
            Cluster::Data(content) => (
                self.append(content)? | IS_UNSHARED,
                if self.settings.has_subclusters {
                    u32::MAX.into()
                } else {
                    0
                },
            ),
            Cluster::Compressed(content) => (self.append_compressed(content)?, 0),
            Cluster::Divided {
                content,
                allocated,
                zeros,
            } => {
                let position = match allocated {
                    0 => 0,
                    _ => self.append(content)? | IS_UNSHARED,
                };
                (position, u64::from(allocated) | u64::from(zeros) << 32)
            }
        };
        self.entries.insert(index, entry);
        Ok(())
    }

    /// Writes an uncompressed cluster, and returns its position.
    fn append(&mut self, content: &[u8]) -> io::Result<u64> {
        let position = self.end.next_multiple_of(1 << self.settings.cluster_bits);
        let file = self.data.unwrap_or(self.image);
        file.write_all_at(content, position)?;
        self.end = position + (1 << self.settings.cluster_bits);
        Ok(position)
    }

    /// Writes a compressed cluster directly behind the previous one, and returns its entry.
    fn append_compressed(&mut self, content: &[u8]) -> io::Result<u64> {
        /// The flag of a compressed cluster.
        const IS_COMPRESSED: u64 = 1 << 62;
        let compressed = if self.settings.uses_zstd {
            encoding::compress_to_vec(content, CompressionLevel::Fastest)
        } else {
            compress_to_vec(content, 6)
        };
        let position = self.end;
        self.image.write_all_at(&compressed, position)?;
        let size = u64::try_from(compressed.len()).map_err(io::Error::other)?;
        self.end = position + size;
        let additional = (position % 512 + size).div_ceil(512) - 1;
        let width = 70 - self.settings.cluster_bits;
        Ok(IS_COMPRESSED | additional << width | position)
    }

    /// Writes the tables and the header.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be written.
    pub fn finish(self) -> io::Result<()> {
        let cluster_size = 1_u64 << self.settings.cluster_bits;
        let entry_size = if self.settings.has_subclusters { 16 } else { 8 };
        let table_length = cluster_size / entry_size;
        let mut end = match self.data {
            Some(_) => cluster_size,
            None => self.end.next_multiple_of(cluster_size),
        };
        let mut tables = BTreeMap::new();
        for (index, (location, bitmap)) in &self.entries {
            let table = tables.entry(index / table_length).or_insert_with(|| {
                let position = end;
                end += cluster_size;
                position
            });
            let position = *table + index % table_length * entry_size;
            self.image.write_all_at(&location.to_be_bytes(), position)?;
            if self.settings.has_subclusters {
                let position = position + 8;
                self.image.write_all_at(&bitmap.to_be_bytes(), position)?;
            }
        }
        for (index, table) in &tables {
            let entry = table | 1 << 63;
            self.image
                .write_all_at(&entry.to_be_bytes(), end + index * 8)?;
        }
        let covered = table_length * cluster_size;
        let count = self.settings.size.div_ceil(covered);
        self.image.set_len(end + count * 8)?;
        let count = u32::try_from(count).map_err(io::Error::other)?;
        self.image.write_all_at(&self.header(end, count), 0)
    }

    /// Returns the header with its extensions.
    fn header(&self, level_1_position: u64, level_1_count: u32) -> Vec<u8> {
        let settings = &self.settings;
        let mut extensions = Vec::new();
        let mut extend = |kind: u32, text: &str| {
            let size = u32::try_from(text.len()).unwrap_or(0);
            extensions.extend([kind.to_be_bytes(), size.to_be_bytes()].concat());
            extensions.extend(text.as_bytes());
            extensions.resize(extensions.len().next_multiple_of(8), 0);
        };
        if let Some((_, format)) = &settings.backing {
            extend(0xe279_2aca, format);
        }
        if let Some(name) = &settings.data_file {
            extend(0x4441_5441, name);
        }
        extensions.extend([0; 8]);
        let header_size: u32 = if settings.version == 2 { 72 } else { 112 };
        let name = settings.backing.as_ref().map_or("", |(name, _)| name);
        let extensions_size = u32::try_from(extensions.len()).unwrap_or(0);
        let name_position = if name.is_empty() {
            0
        } else {
            u64::from(header_size + extensions_size)
        };
        let features = u64::from(settings.data_file.is_some()) << 2
            | u64::from(settings.uses_zstd) << 3
            | u64::from(settings.has_subclusters) << 4;
        let mut header = b"QFI\xfb".to_vec();
        header.extend(settings.version.to_be_bytes());
        header.extend(name_position.to_be_bytes());
        header.extend(u32::try_from(name.len()).unwrap_or(0).to_be_bytes());
        header.extend(settings.cluster_bits.to_be_bytes());
        header.extend(settings.size.to_be_bytes());
        header.extend(0_u32.to_be_bytes());
        header.extend(level_1_count.to_be_bytes());
        header.extend(level_1_position.to_be_bytes());
        header.extend([0; 24]);
        if settings.version > 2 {
            header.extend(features.to_be_bytes());
            header.extend([0; 16]);
            header.extend(4_u32.to_be_bytes());
            header.extend(header_size.to_be_bytes());
            header.extend([u8::from(settings.uses_zstd), 0, 0, 0, 0, 0, 0, 0]);
        }
        header.extend(extensions);
        header.extend(name.as_bytes());
        header
    }
}
