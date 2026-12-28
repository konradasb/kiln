//! The lookup of the contents of a snapshot in the snapshot and its ancestors.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::PathBuf;

use kiln_snapshot::{
    CHANGED_PAGES_FILE, Checksum, Description, DiskContents, MEMORY_FILE, MemoryChain, PAGE_SIZE,
    PageSet, STATE_FILE, SavedDisk, SnapshotId, read_description,
};

use super::RestoreError;
use super::saved_directory::{SavedDirectory, cannot_open};

/// A snapshot in its directory.
#[derive(Clone, Copy, Debug)]
struct Member<'chain> {
    /// The directory.
    directory: &'chain SavedDirectory,
    /// The description in the state file.
    description: &'chain Description,
}

/// A snapshot and its possible ancestors.
#[derive(Debug)]
pub(super) struct Chain<'chain> {
    /// The snapshot.
    newest: Member<'chain>,
    /// The possible ancestors, by ID. Snapshots that are not needed are ignored.
    parents: BTreeMap<SnapshotId, (&'chain SavedDirectory, Description)>,
    /// The snapshot at which the chain ends, if only the changes since that snapshot are required.
    since: Option<SnapshotId>,
}

/// The contents of a disk in a chain.
#[derive(Debug)]
pub(super) struct DiskLayers {
    /// The paths of the files with data of the disk, starting with the oldest snapshot.
    pub(super) files: Vec<PathBuf>,
    /// The IDs of the snapshots with these files, in the same order.
    pub(super) snapshots: Vec<SnapshotId>,
    /// The part of the disk that the files contain together.
    pub(super) contents: DiskContents,
}

/// The memory of the incremental snapshots, starting with the newest, and the memory of the full
/// snapshot, if the chain contains one.
type MemoryFiles = (Vec<(File, PageSet)>, Option<File>);

impl<'chain> Chain<'chain> {
    /// Reads the descriptions of the snapshots in `parents`, which can be in any order.
    ///
    /// # Errors
    ///
    /// Fails if a description cannot be read.
    pub(super) fn read(
        directory: &'chain SavedDirectory,
        description: &'chain Description,
        parents: &'chain [SavedDirectory],
    ) -> Result<Self, RestoreError> {
        let parents = parents.iter().map(|parent| {
            let read = read_description(parent.read(STATE_FILE)?);
            let description = read.map_err(|source| RestoreError::State {
                path: parent.path_of(STATE_FILE),
                source,
            })?;
            Ok((description.id, (parent, description)))
        });
        Ok(Self {
            newest: Member {
                directory,
                description,
            },
            parents: parents.collect::<Result<_, RestoreError>>()?,
            since: None,
        })
    }

    /// Ends the chain before this snapshot.
    pub(super) fn since(self, since: Option<SnapshotId>) -> Self {
        Self { since, ..self }
    }

    /// Returns the parent of a snapshot, or `None` at the end of the chain.
    fn parent_of(&self, member: Member<'_>) -> Result<Option<Member<'_>>, RestoreError> {
        let parent = member.description.parent;
        let Some(parent) = parent.filter(|parent| Some(*parent) != self.since) else {
            return Ok(None);
        };
        let known = self.parents.get(&parent);
        let (directory, description) = known.ok_or_else(|| RestoreError::NoParent {
            path: member.directory.path().to_owned(),
            parent,
        })?;
        Ok(Some(Member {
            directory,
            description,
        }))
    }

    /// Visits the newest snapshot, its parent, and so on, until `visit` returns
    /// [`Search::Finished`].
    ///
    /// # Errors
    ///
    /// Fails if a snapshot is missing, or if `visit` fails.
    fn walk<'walk>(
        &'walk self,
        mut visit: impl FnMut(Member<'walk>) -> Result<Search, RestoreError>,
    ) -> Result<(), RestoreError> {
        let mut member = self.newest;
        // Without a cycle, the chain contains each snapshot at most once.
        for _ in 0..=self.parents.len() {
            if visit(member)? == Search::Finished {
                return Ok(());
            }
            let Some(parent) = self.parent_of(member)? else {
                return Ok(());
            };
            member = parent;
        }
        Err(member.unsuitable("the snapshot is its own ancestor"))
    }

    /// Opens the files with the complete memory.
    ///
    /// # Errors
    ///
    /// Fails if a snapshot is missing, or if a file is unreadable or does not match the others.
    pub(super) fn open_memory(&self) -> Result<MemoryChain, RestoreError> {
        let (increments, full) = self.open_memory_files()?;
        let full = full.ok_or_else(|| {
            self.newest
                .unsuitable("the snapshot has no full snapshot as an ancestor")
        })?;
        Ok(MemoryChain::new(increments, full))
    }

    /// Opens the files with the memory, and returns the pages that they contain, or `None` for the
    /// complete memory. The other pages must not be read.
    ///
    /// # Errors
    ///
    /// Fails like [`Self::open_memory`].
    pub(super) fn open_memory_to_merge(
        &self,
    ) -> Result<(MemoryChain, Option<PageSet>), RestoreError> {
        let (mut increments, full) = self.open_memory_files()?;
        if let Some(full) = full {
            return Ok((MemoryChain::new(increments, full), None));
        }
        let oldest = increments.pop();
        let (oldest, mut pages) =
            oldest.ok_or_else(|| self.newest.unsuitable("the snapshot contains no memory"))?;
        for (_, newer) in &increments {
            pages.insert_all(newer);
        }
        // Pages in the set that are in no newer snapshot are in the oldest one.
        Ok((MemoryChain::new(increments, oldest), Some(pages)))
    }

    /// Opens the memory file of each snapshot.
    fn open_memory_files(&self) -> Result<MemoryFiles, RestoreError> {
        let memory_bytes = self.newest.description.memory_bytes;
        let mut increments = Vec::new();
        let mut full = None;
        self.walk(|member| {
            if member.description.memory_bytes != memory_bytes {
                return Err(
                    member.unsuitable("the memory size differs from that of the other snapshots")
                );
            }
            let memory = open_memory(member.directory, memory_bytes)?;
            if member.description.parent.is_none() {
                full = Some(memory);
                return Ok(Search::Finished);
            }
            let pages = read_changed_pages(member.directory, member.description)?;
            increments.push((memory, pages));
            Ok(Search::Continue)
        })?;
        Ok((increments, full))
    }

    /// Returns the files with data of a disk of the newest snapshot, without opening them.
    ///
    /// # Errors
    ///
    /// Fails if a snapshot is missing, or does not contain the disk.
    pub(super) fn disk_layers(&self, id: &str) -> Result<DiskLayers, RestoreError> {
        let (mut files, mut snapshots) = (Vec::new(), Vec::new());
        let mut found = DiskContents::Unchanged;
        self.walk(|member| {
            let contents = member.description.contents_of_disk(id);
            let contents = contents.ok_or_else(|| {
                member.unsuitable(
                    "the snapshot lacks a disk of which another snapshot has only the changes",
                )
            })?;
            if contents != DiskContents::Unchanged {
                files.push(member.directory.layer_path(&SavedDisk::file_name(id)));
                snapshots.push(member.description.id);
                found = contents;
            }
            Ok(match contents {
                DiskContents::Full => Search::Finished,
                DiskContents::Changes | DiskContents::Unchanged => Search::Continue,
            })
        })?;
        files.reverse();
        snapshots.reverse();
        Ok(DiskLayers {
            files,
            snapshots,
            contents: found,
        })
    }
}

/// Whether to visit the parent of a snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Search {
    /// The parent has required contents.
    Continue,
    /// All contents have been found.
    Finished,
}

impl Member<'_> {
    /// Returns the error for a snapshot that does not match the others.
    fn unsuitable(self, problem: &'static str) -> RestoreError {
        RestoreError::Unsuitable {
            path: self.directory.path_of(STATE_FILE),
            problem,
        }
    }
}

/// Opens the memory file in a snapshot directory. The file must have the expected size.
fn open_memory(directory: &SavedDirectory, expected: u64) -> Result<File, RestoreError> {
    let path = directory.path_of(MEMORY_FILE);
    let file = directory.open(MEMORY_FILE)?;
    let metadata = file.metadata();
    let actual = metadata.map_err(cannot_open(&path))?.len();
    // The size in the description is untrusted, and must not cause an allocation.
    if actual != expected {
        return Err(RestoreError::WrongLength {
            path,
            actual,
            expected,
        });
    }
    Ok(file)
}

/// The maximum memory size of an incremental snapshot, 8 TiB. The set of its changed pages then has
/// 256 MiB. KVM accepts no larger memory region.
const MAX_MEMORY_BYTES: u64 = 8 << 40;

/// Reads the set of pages in an incremental snapshot.
fn read_changed_pages(
    directory: &SavedDirectory,
    description: &Description,
) -> Result<PageSet, RestoreError> {
    let path = directory.path_of(CHANGED_PAGES_FILE);
    let unsuitable = |problem| RestoreError::Unsuitable {
        path: path.clone(),
        problem,
    };
    if description.page_bytes != PAGE_SIZE {
        return Err(unsuitable("the page size is not 4 KiB"));
    }
    // The memory file can be sparse, so its size does not limit that of the set.
    if description.memory_bytes > MAX_MEMORY_BYTES {
        return Err(unsuitable("the memory size exceeds 8 TiB"));
    }
    let page_count = description.page_count();
    let mut bytes = Vec::new();
    // One additional byte detects a file that is too long.
    let limit = PageSet::file_size(page_count).saturating_add(1);
    let file = directory.read(CHANGED_PAGES_FILE)?;
    let read = file.take(limit).read_to_end(&mut bytes);
    read.map_err(cannot_open(&path))?;
    if description.changed_pages_crc32 != Some(Checksum::of(&bytes)) {
        return Err(unsuitable("the checksum is incorrect"));
    }
    PageSet::from_bytes(&bytes, page_count)
        .map_err(|_| unsuitable("the number of pages differs from the memory size"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn the_set_of_changed_pages_has_a_maximum_size() {
        let description = |memory_bytes: u64| -> Description {
            let json = serde_json::json!({
                "id": "00000000000000000000000000000001",
                "kiln": "1.0.0",
                "architecture": "x86_64",
                "created": "2026-12-28T12:00:00Z",
                "memory_bytes": memory_bytes,
                "page_bytes": PAGE_SIZE,
            });
            serde_json::from_value(json).unwrap()
        };
        let missing = SavedDirectory::at(Path::new("/nonexistent"));
        let read = |size| read_changed_pages(&missing, &description(size));
        // The size is checked before the file is opened.
        let accepted = read(MAX_MEMORY_BYTES).unwrap_err();
        assert!(
            !matches!(accepted, RestoreError::Unsuitable { .. }),
            "{accepted}"
        );
        let refused = read(MAX_MEMORY_BYTES + PAGE_SIZE).unwrap_err();
        assert!(refused.to_string().contains("exceeds 8 TiB"), "{refused}");
    }
}
