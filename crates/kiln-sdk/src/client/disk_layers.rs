//! Requests to merge the layers of a disk while the VM is running.

use std::fs::{self, File, OpenOptions};
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{self, Path};

use kiln_api::{LayerCounts, MergeUnlistedLayers, PassedFile, UseMergedLayer, Vm};
use kiln_file_sync::sync_directory_if_possible;

use super::Client;
use super::devices::device_path;
use super::requests::{read, to_json};
use crate::Error;
use crate::disk_file::page_cache_of;
use crate::fork_files::open_readable;

impl Client {
    /// Merges the layers of a disk that its spec does not contain into a new file, and returns the
    /// numbers of the layers. They are former temporary overlays, which have no path, or come from
    /// a snapshot below a temporary overlay. The VM needs `lifecycle.forkable` in its spec. The
    /// guest is paused briefly at the start, and runs during the merge.
    ///
    /// If the spec contains no layers, [`Self::use_merged_layer`] can replace the layers with this
    /// file. Otherwise, merge the file with the layers in the spec first. `kiln disk merge --vm`
    /// performs all steps.
    ///
    /// Only the current user can read the file. No file remains after an error, or if the disk has
    /// no such layers.
    ///
    /// # Errors
    ///
    /// Fails if the file exists or cannot be written, if the VM does not exist, is on another host
    /// or is not forkable, or if it stops or reboots during the merge.
    pub fn merge_unlisted_layers(
        &self,
        name: &str,
        id: &str,
        merged: &Path,
    ) -> Result<LayerCounts, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        let mut options = OpenOptions::new();
        let file = options
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(merged);
        let not_written = |source| Error::Overlay {
            path: merged.to_owned(),
            source,
        };
        let file = file.map_err(not_written)?;
        let counts = self.request_layer_merge(name, id, &file);
        // The VM has made the content durable, but not the name. The caller can remove the original
        // layers after this method.
        let counts = counts.and_then(|counts| {
            let synced = sync_directory_if_possible(merged).map_err(not_written);
            synced.map(|()| counts)
        });
        if !matches!(&counts, Ok(counts) if counts.unlisted > 0)
            && let Err(error) = fs::remove_file(merged)
        {
            log::warn!("cannot remove {}: {error}", merged.display());
        }
        counts
    }

    /// Requests a merge, and passes the file for it.
    fn request_layer_merge(&self, name: &str, id: &str, file: &File) -> Result<LayerCounts, Error> {
        let request = MergeUnlistedLayers {
            file: PassedFile { fd: 0 },
        };
        let target = format!("{}/unlisted-layers", device_path(name, "disks", id));
        let response =
            self.send_with_files("POST", &target, &to_json(&request)?, &[file.as_fd()])?;
        read(&response.body)
    }

    /// Replaces the lowest `count` layers of a disk with the merged layer in the file `merged`, and
    /// returns the VM. The content of the disk stays the same. The VM needs `lifecycle.forkable` in
    /// its spec, and the guest is paused during the replacement.
    ///
    /// `kiln disk merge` creates such a file from the lowest layers in the spec, also while the VM
    /// is running. Its option `--vm` performs both steps. The file can also contain the layers of
    /// [`Self::merge_unlisted_layers`].
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be opened, if the VM does not exist, is on another host or is not
    /// forkable, or if the file does not contain exactly these layers. The VM is unchanged after an
    /// [`Error::Problem`].
    pub fn use_merged_layer(
        &self,
        name: &str,
        id: &str,
        count: usize,
        merged: &Path,
    ) -> Result<Vm, Error> {
        if self.socket().is_none() {
            return Err(Error::FilesNotSent);
        }
        let open = |source| Error::Overlay {
            path: merged.to_owned(),
            source,
        };
        let path = path::absolute(merged).map_err(open)?;
        let spec = self.vm(name)?.spec;
        let disk = spec
            .disks
            .iter()
            .find(|disk| disk.id.as_deref() == Some(id));
        // The VM refuses an unknown disk.
        let page_cache = disk.map_or_default(page_cache_of);
        let layer = open_readable(merged, page_cache).map_err(open)?;
        let request = UseMergedLayer {
            count,
            path,
            layer: PassedFile { fd: 0 },
        };
        let target = format!("{}/merged-layer", device_path(name, "disks", id));
        let response =
            self.send_with_files("PUT", &target, &to_json(&request)?, &[layer.as_fd()])?;
        read(&response.body)
    }
}
