//! Discard by a Linux guest, which frees storage of the host.

use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use kiln_spec::DiskSpec;

use crate::machine::{run_script, spec_with_root};
use crate::scratch_file::ScratchFile;

/// The size of the disk in bytes.
const SIZE: u64 = 32 << 20;

/// Returns the storage that a file occupies, in bytes.
fn storage(path: &Path) -> u64 {
    fs::metadata(path).unwrap().blocks() * 512
}

#[test]
#[ignore = "needs a lab host"]
fn a_discarded_disk_occupies_no_storage() {
    let disk = ScratchFile::new("discarded-disk");
    File::create(disk.path()).unwrap().set_len(SIZE).unwrap();
    let mut spec = spec_with_root();
    spec.disks.push(DiskSpec::new(disk.path()));
    let output = run_script(
        spec,
        "busybox mount -t sysfs sys /sys; \
         busybox tr '\\0' A </dev/zero | busybox dd of=/dev/vdb bs=1M count=32 iflag=fullblock conv=fsync; \
         busybox blkdiscard -o 1048576 -l 30408704 /dev/vdb && echo DISCARDED; \
         echo ZEROES $(cat /sys/block/vdb/queue/write_zeroes_max_bytes); \
         busybox sync",
    );
    assert!(output.contains("DISCARDED\r"), "{output}");
    assert!(output.contains("ZEROES 134217728\r"), "{output}");
    let content = fs::read(disk.path()).unwrap();
    assert_eq!(u64::try_from(content.len()).unwrap(), SIZE);
    let mebibyte = 1 << 20;
    assert!(content[..mebibyte].iter().all(|byte| *byte == b'A'));
    assert!(
        content[mebibyte..30 * mebibyte]
            .iter()
            .all(|byte| *byte == 0)
    );
    assert!(content[30 * mebibyte..].iter().all(|byte| *byte == b'A'));
    let occupied = storage(disk.path());
    assert!((3 << 20..4 << 20).contains(&occupied), "{occupied} bytes");
}

#[test]
#[ignore = "needs a lab host"]
fn a_trimmed_file_system_shrinks_its_overlay() {
    let overlay = ScratchFile::new("trimmed-overlay");
    let run = |command: &str| {
        let mut spec = spec_with_root();
        spec.disks[0].read_only = false;
        spec.disks[0].overlay = Some(overlay.path().to_owned());
        let script = format!(
            "busybox mount -t proc proc /proc; busybox mount -o remount,rw /; {command}; \
             busybox sync; busybox mount -o remount,ro /; ls /bin >/dev/null && echo INTACT"
        );
        let output = run_script(spec, &script);
        assert!(output.contains("INTACT\r"), "{output}");
        assert!(!output.contains("EXT4-fs error"), "{output}");
        storage(overlay.path())
    };
    let full = run("busybox dd if=/dev/urandom of=/file bs=1M count=16");
    assert!(full >= 16 << 20, "{full} bytes");
    let trimmed = run("busybox rm /file; busybox sync; busybox fstrim /");
    assert!(trimmed <= full - (15 << 20), "{trimmed} of {full} bytes");
}
