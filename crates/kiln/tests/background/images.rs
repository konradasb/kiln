//! Container images with `BusyBox` for the tests of their VMs.

use std::fs;

use kiln_lab_files::lab_image_layer;
use kiln_oci_image::Digest;
use kiln_oci_image::verification::{ArchiveWriter, Header, docker_archive_with};
use serde_json::Value;

use crate::user::User;

/// The name of the image in the store.
pub(crate) const IMAGE: &str = "app";

/// The accounts in the image. The user `app` is also a member of the group `extra`.
const ACCOUNTS: [(&[u8], &str); 2] = [
    (
        b"etc/passwd",
        "root:x:0:0:root:/root:/bin/sh\napp:x:1000:1000:app:/home/app:/bin/sh\n",
    ),
    (
        b"etc/group",
        "root:x:0:\napp:x:1000:\nstaff:x:50:\nextra:x:77:app\n",
    ),
];

/// Creates an image with this configuration of its program, and imports it.
pub(crate) fn import(user: &User, settings: &Value) {
    let mut accounts = ArchiveWriter::default();
    for (path, content) in ACCOUNTS {
        let header = Header {
            path,
            ..Header::default()
        };
        accounts.add(&header, content.as_bytes());
    }
    let layers = [fs::read(lab_image_layer()).unwrap(), accounts.finish()];
    let digests = layers.each_ref().map(|layer| Digest::of(layer));
    let archive = docker_archive_with(IMAGE, &layers, &digests, &settings.to_string());
    let path = user.directory.join("image.tar");
    fs::write(&path, archive).unwrap();
    user.kiln(&["image", "import", path.to_str().unwrap()]);
}

/// Returns the number of VMs with files next to the images.
pub(crate) fn vms_with_files(user: &User) -> usize {
    let directory = user.directory.join("images/vms");
    fs::read_dir(directory).map_or(0, Iterator::count)
}
