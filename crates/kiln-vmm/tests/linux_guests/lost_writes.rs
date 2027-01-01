//! Writes that the host loses after the guest has received a response, on storage that recovers.

use std::fs::File;
use std::path::Path;
use std::process::Command;

use kiln_file_sync::check_write_back;
use kiln_vmm::MachineError;

use crate::network_block_device::NetworkBlockDevice;
use crate::open_flushes::{Mounted, start_on};
use crate::overlays::{empty_disk, serving, start};
use crate::saved_disks::change;
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// The size of the block device. It has space for the journal of a file system.
const SIZE: usize = 32 << 20;

/// The content that the storage refuses.
const REFUSED: &str = "REFUSED";

/// Writes a sector to the second disk, and flushes the disk.
const WRITE_AND_FLUSH: &str =
    "echo flushed | busybox dd of=/dev/vdb bs=512 seek=16 conv=fsync,sync 2>/dev/null";

/// Linux reports the error only once for each open file, and regards the lost data as written.
#[test]
#[ignore = "needs a lab host"]
fn no_later_flush_hides_a_lost_write() {
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(SIZE, SIZE);
    let mounted = Mounted::new("lost-write-storage");
    let base = empty_disk("lost-write-base");
    let directory = Directory::new("lost-write");
    let socket = directory.0.join("socket");
    let mut vm = start_on(&mounted, base.path(), &socket);
    let flushed = ask(&socket, WRITE_AND_FLUSH);
    assert!(flushed.ends_with("exit 0\n"), "{flushed}");
    let observer = File::open(mounted.0.0.join("overlay")).unwrap();
    check_write_back(&observer).unwrap();

    // The guest does not flush this write, and the host loses it in the background.
    served.lock().unwrap().refused = Some(REFUSED.as_bytes());
    change(&socket, REFUSED);
    let synced = Command::new("sync")
        .arg("--file-system")
        .arg(&mounted.0.0)
        .status();
    // The command itself may fail with the error of the storage.
    assert!(synced.is_ok());
    {
        let mut served = served.lock().unwrap();
        assert!(served.refusal_count > 0);
        served.refused = None;
    }

    // The storage works again, but the data is lost.
    check_write_back(&observer).unwrap_err();
    for _ in 0..2 {
        let answer = ask(&socket, WRITE_AND_FLUSH);
        assert!(answer.ends_with("exit 1\n"), "{answer}");
    }
    let saved = Directory::new("lost-write-snapshot");
    let refused = vm.save(saved.files_with_disk(None));
    assert!(refused.is_err() || outcome(&mut vm).is_err());
    vm.kill();
    let stop = vm.stop_cause().unwrap();
    let error = stop.error.as_ref().unwrap();
    assert!(
        matches!(error, MachineError::LastWritesLost { .. }),
        "{error}"
    );
}

/// The guest knows of the loss, and can continue. The image may be incomplete nevertheless.
#[test]
#[ignore = "needs a lab host"]
fn a_snapshot_and_a_stop_report_lost_writes_of_a_raw_disk() {
    let mut storage = NetworkBlockDevice::new();
    let served = storage.serve(1 << 20, 1 << 20);
    let directory = Directory::new("lost-raw-write");
    let socket = directory.0.join("socket");
    let mut spec = serving(NetworkBlockDevice::path(), Path::new("/unused"), &socket);
    spec.disks[1].overlay = None;
    let mut vm = start(spec);

    served.lock().unwrap().refused = Some(b"flushed");
    let answer = ask(&socket, WRITE_AND_FLUSH);
    assert!(answer.ends_with("exit 1\n"), "{answer}");
    served.lock().unwrap().refused = None;
    let answer = ask(&socket, WRITE_AND_FLUSH);
    assert!(answer.ends_with("exit 0\n"), "{answer}");

    let refused = vm.save(directory.files());
    assert!(refused.is_err() || outcome(&mut vm).is_err());
    vm.kill();
    let stop = vm.stop_cause().unwrap();
    let error = stop.error.as_ref().unwrap();
    assert!(matches!(error, MachineError::WritesLost { .. }), "{error}");
}
