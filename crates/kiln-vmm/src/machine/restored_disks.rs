//! The disks of a restored VM with data in snapshots.

use std::collections::BTreeMap;
use std::mem;
use std::path::PathBuf;

use kiln_spec::{DiskSpec, VmSpec};

/// The files of disks in snapshots, by the ID of the disk. All data of a disk without an entry is
/// in the files of its spec. The files can be in the passed directory of a snapshot.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RestoredDisks(BTreeMap<String, Vec<PathBuf>>);

impl FromIterator<(String, Vec<PathBuf>)> for RestoredDisks {
    fn from_iter<T: IntoIterator<Item = (String, Vec<PathBuf>)>>(disks: T) -> Self {
        Self(disks.into_iter().collect())
    }
}

impl RestoredDisks {
    /// Adds a disk with its files, starting with the oldest snapshot.
    pub(crate) fn insert(&mut self, id: String, files: Vec<PathBuf>) {
        self.0.insert(id, files);
    }

    /// Returns the files of a disk in snapshots, or `None` if the snapshots do not contain the
    /// disk.
    pub(super) fn files_of(&self, disk: &DiskSpec) -> Option<&[PathBuf]> {
        let files = self.0.get(disk.id.as_deref()?)?;
        Some(files)
    }

    /// Moves the files of all disks with a persistent overlay to the layers in the spec. Such an
    /// overlay can be used after the stop of the VM, and depends on these layers.
    pub(super) fn list_in(&mut self, spec: &mut VmSpec) {
        for disk in spec.disks.iter_mut().filter(|disk| disk.overlay.is_some()) {
            let files = disk.id.as_ref().and_then(|id| self.0.get_mut(id));
            disk.layers.extend(files.map_or_default(mem::take));
        }
    }
}
