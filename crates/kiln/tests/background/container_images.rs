//! Tests of VMs with the disk of a container image.

use std::fs;

use kiln_oci_image::Digest;
use kiln_oci_image::verification::{ArchiveWriter, Header, docker_archive};
use kiln_test_files::TestDirectory;
use serde_json::Value;

use crate::user::{Outcome, User};

/// Checks the filesystem, which the guest can also change.
const USE_DISK: &str = "busybox mount -t devtmpfs none /dev; busybox mount -t ext4 /dev/vdb /mnt; \
    busybox cat /mnt/directory/file; busybox readlink /mnt/link; echo changed >/mnt/directory/file; \
    busybox umount /mnt; busybox mount -t ext4 /dev/vdb /mnt; busybox cat /mnt/directory/file; \
    echo READY; while true; do busybox sleep 1; done";

#[test]
#[ignore = "needs a lab host"]
fn a_guest_uses_the_disk_of_an_image_which_is_then_not_removed() {
    let user = User::new();
    let mut writer = ArchiveWriter::default();
    let file = Header {
        path: b"directory/file",
        ..Header::default()
    };
    writer.add(&file, b"original\n");
    let link = Header {
        path: b"link",
        kind: b'2',
        target: b"directory/file",
        ..Header::default()
    };
    writer.add(&link, b"");
    let layer = writer.finish();
    let digest = Digest::of(&layer);
    let archive = user.directory.join("image.tar");
    fs::write(&archive, docker_archive("app:1", &[layer], &[digest])).unwrap();
    let outcome = user.try_kiln(&["image", "import", archive.to_str().unwrap()]);
    assert_eq!(outcome.output, "app:1\n", "{outcome:?}");
    let list = user.try_kiln(&["image", "list", "--output", "json"]).output;
    let list: Value = serde_json::from_str(&list).unwrap();
    let disk = list["images"][0]["disk"].as_str().unwrap();
    let written = fs::metadata(disk).unwrap().modified().unwrap();

    let overlay = user.directory.to_str().unwrap();
    let with_disk = format!("--disk=path={disk},temporary_overlay={overlay}");
    user.run_script_with(&["run", "--detach"], "web", USE_DISK, &[&with_disk]);
    user.wait_for_output("web", "original\r\n");
    user.wait_for_output("web", "directory/file\r\n");
    user.wait_for_output("web", "changed\r\nREADY");
    let expect_refusal = || {
        let outcome = user.try_kiln(&["image", "remove", "app:1"]);
        assert_eq!(outcome.code, Some(5), "{outcome:?}");
        assert!(outcome.error.contains("by the VM `web`"), "{outcome:?}");
    };
    expect_refusal();
    user.kiln(&["stop", "--force", "web"]);
    expect_refusal();
    // Root has another runtime directory in a service than after a login.
    let service = TestDirectory::new("service");
    let mut remove = user.command(&["image", "remove", "app:1"]);
    remove.env("XDG_RUNTIME_DIR", &*service);
    let outcome = Outcome::of(remove);
    assert_eq!(outcome.code, Some(5), "{outcome:?}");
    assert!(outcome.error.contains("in another runtime directory"));
    assert_eq!(fs::metadata(disk).unwrap().modified().unwrap(), written);
    user.kiln(&["rm", "web"]);
    let outcome = user.try_kiln(&["image", "remove", "app:1"]);
    assert_eq!(outcome.code, Some(0), "{outcome:?}");
    assert!(!fs::exists(disk).unwrap());
}
