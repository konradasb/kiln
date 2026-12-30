//! Tests of snapshots and dumps, whose files the client creates.

use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::SnapshotDisks;

#[test]
fn a_snapshot_is_a_private_directory() {
    let served = Served::start();
    let client = &served.client;
    let directory = socket().with_extension("snapshot");
    let options = SnapshotOptions::default();
    let save = |options: &SnapshotOptions| client.create_snapshot("web", &directory, options);
    let error = save(&options).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    assert!(!directory.exists());

    client.create(&request_with_disks().started()).unwrap();
    assert_eq!(save(&options).unwrap().kiln, "1.2.3");
    // The service wrote to the files that it received. They include the disk with a temporary
    // overlay, whose content would otherwise be lost.
    let content = |name: &str| fs::read_to_string(directory.join(name)).ok();
    let disks = || ["disk-disk0", "disk-disk1", "disk-disk2"].map(content);
    for name in ["state", "memory"] {
        assert_eq!(content(name).as_deref(), Some(name));
    }
    assert_eq!(disks(), [None, Some("disk1".to_owned()), None]);
    let error = save(&options).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::SnapshotNotWritten));
    assert_eq!(content("state").as_deref(), Some("state"));
    fs::remove_dir_all(&directory).unwrap();

    let options = SnapshotOptions {
        parent: Some("the parent".to_owned()),
        disks: SnapshotDisks::WithOverlay,
    };
    save(&options).unwrap();
    assert_eq!(content("changed-pages").as_deref(), Some("the parent"));
    let both = ["disk0", "disk1"].map(|id| Some(id.to_owned()));
    assert_eq!(disks()[..2], both);
    assert_eq!(disks()[2], None);
    fs::remove_dir_all(&directory).unwrap();

    let named = |id: &str| SnapshotOptions {
        disks: SnapshotDisks::Named(vec![id.to_owned()]),
        ..SnapshotOptions::default()
    };
    save(&named("disk0")).unwrap();
    assert_eq!(disks()[..2], both);
    fs::remove_dir_all(&directory).unwrap();
    // The first disk has no overlay, and the second one does not exist.
    for id in ["disk2", "disk3"] {
        let error = save(&named(id)).unwrap_err();
        assert!(error.to_string().contains(id), "{error}");
        assert!(!directory.exists());
    }
}

#[test]
fn a_snapshot_can_be_streamed() {
    let served = Served::start();
    served
        .client
        .create(&request_with_disks().started())
        .unwrap();
    let (mut reader, writer) = io::pipe().unwrap();
    let options = SnapshotOptions::default();
    let stream = |output| served.client.stream_snapshot("web", output, &options);
    assert_eq!(stream(writer).unwrap().kiln, "1.2.3");
    let mut sent = String::new();
    reader.read_to_string(&mut sent).unwrap();
    assert_eq!(sent, "stream of {\"disk1\"}");
}

#[test]
fn a_dump_is_a_new_private_file() {
    let served = Served::start();
    let client = &served.client;
    let path = socket().with_extension("core");
    let error = client.create_dump("web", &path).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::VmNotFound));
    assert!(!path.exists());
    client.create(&request_with_disks().started()).unwrap();
    client.create_dump("web", &path).unwrap();
    assert_eq!(fs::read_to_string(&path).unwrap(), "dump");
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    // An existing file is never overwritten.
    let error = client.create_dump("web", &path).unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::SnapshotNotWritten));
    assert_eq!(fs::read_to_string(&path).unwrap(), "dump");
    fs::remove_file(&path).unwrap();
}

#[test]
fn a_cancelled_snapshot_leaves_no_files() {
    let served = Served::with_snapshots(SavingState::Writing);
    let vm = request_with_disks().started();
    served.client.create(&vm).unwrap();
    served.cancel_snapshot(&served.client);
}

/// Returns the request for a VM with a persistent overlay, a temporary overlay, and a disk without
/// an overlay.
fn request_with_disks() -> CreateVm {
    let disk = |overlay: Option<&str>, temporary: Option<&str>| DiskSpec {
        overlay: overlay.map(Into::into),
        temporary_overlay: temporary.map(Into::into),
        ..DiskSpec::new("/disk")
    };
    let mut spec = VmSpec {
        name: Some("web".to_owned()),
        disks: vec![
            disk(Some("/kept"), None),
            disk(None, Some("/tmp")),
            disk(None, None),
        ],
        ..VmSpec::default()
    };
    spec.name_devices();
    CreateVm::new(spec)
}
