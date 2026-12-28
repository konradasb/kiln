//! The disks of a snapshot whose files come from a disk server.
//!
//! The files become layers in the spec of the restored VM. A later snapshot, fork or start of this
//! VM then refers to them by name, and never has to fetch them completely.

use kiln_snapshot::{SavedDisk, SnapshotId};
use kiln_spec::{LayerServerSpec, VmSpec};

use super::chain::DiskLayers;
use crate::machine::RestoredDisks;

/// Lists the files of disks as images of `server` in the spec, above the layers that it already
/// contains. Returns the disks without files, so that each still gets a new overlay.
pub(super) fn list_in(
    spec: &mut VmSpec,
    server: &LayerServerSpec,
    saved: Vec<(String, DiskLayers)>,
) -> RestoredDisks {
    let mut disks = RestoredDisks::default();
    for (id, contents) in saved {
        let mut known = spec.disks.iter_mut();
        if let Some(disk) = known.find(|disk| disk.id.as_ref() == Some(&id)) {
            disk.set_layer_server(server.clone());
            let snapshots = contents.snapshots.into_iter();
            let layers = snapshots.map(|snapshot| server.layer(&image_name(snapshot, &id)));
            disk.layers.extend(layers);
        }
        disks.insert(id, Vec::new());
    }
    disks
}

/// Returns the name of the image with the file of a disk in a snapshot.
fn image_name(snapshot: SnapshotId, disk: &str) -> String {
    format!("{snapshot}/{}", SavedDisk::file_name(disk))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use kiln_snapshot::DiskContents;
    use serde_json::json;

    use super::*;

    #[test]
    fn the_files_become_layers_of_the_server() {
        let mut spec: VmSpec = serde_json::from_value(json!({
            "disks": [
                { "id": "root", "path": "/base", "temporary_overlay": "/tmp",
                  "layers": ["/warm", "/old/7/disk-root"], "layer_server": { "socket": "/old" } },
                { "id": "data", "path": "/data", "overlay": "/new" },
            ],
        }))
        .unwrap();
        let data = spec.disks[1].clone();
        let snapshots = ["1".repeat(32), "2".repeat(32)];
        let contents = DiskLayers {
            files: Vec::new(),
            snapshots: snapshots
                .iter()
                .map(|id| serde_json::from_value(json!(id)).unwrap())
                .collect(),
            contents: DiskContents::Full,
        };
        let server = LayerServerSpec::new("/run/s");
        let disks = list_in(&mut spec, &server, vec![("root".to_owned(), contents)]);
        let [first, second] = snapshots.map(|id| format!("/run/s/{id}/disk-root"));
        let expected = ["/warm", "/run/s/7/disk-root", &first, &second].map(PathBuf::from);
        assert_eq!(spec.disks[0].layers, expected);
        assert_eq!(spec.disks[0].layer_server, Some(server));
        assert_eq!(spec.disks[1], data);
        let mut expected = RestoredDisks::default();
        expected.insert("root".to_owned(), Vec::new());
        assert_eq!(disks, expected);
    }
}
