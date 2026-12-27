//! The root disk and a writable disk of Linux.

use std::fmt::Write;
use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use kiln_error_codes::ErrorCode;
use kiln_vmm::PausedMachine;

use kiln_spec::DiskSpec;

use crate::machine::{run_script, spec_with_root};
use crate::network_block_device::NetworkBlockDevice;
use crate::scratch_file::ScratchFile;

/// Opens a block device exclusively.
const O_EXCL: i32 = 0o200;

/// The size of the empty disk in bytes.
const SIZE: usize = 32 << 20;

/// Writes numbers to the empty disk, and reads them back without the page cache.
const SCRIPT: &str = "busybox mount -t proc proc /proc; \
    busybox seq 1 1000000 | dd of=/dev/vdb bs=64k conv=fsync; \
    echo 3 >/proc/sys/vm/drop_caches; \
    echo READ-BACK $(head -n 1000000 /dev/vdb | busybox md5sum)";

/// The MD5 sum of the numbers from 1 to 1,000,000, one in each line.
const NUMBERS_SUM: &str = "8a7095c1c23bfadc311fe6b16d950582";

#[test]
#[ignore = "needs a lab host"]
fn linux_boots_from_a_disk_and_writes_to_another() {
    let scratch = ScratchFile::new("disk");
    let size = u64::try_from(SIZE).unwrap();
    File::create(scratch.path()).unwrap().set_len(size).unwrap();

    let mut spec = spec_with_root();
    spec.disks.push(DiskSpec::new(scratch.path()));
    let output = run_script(spec, SCRIPT);

    let mut numbers = String::new();
    for number in 1..=1_000_000 {
        writeln!(numbers, "{number}").unwrap();
    }
    let content = fs::read(scratch.path()).unwrap();
    assert_eq!(content.len(), SIZE);
    let (written, rest) = content.split_at(numbers.len());
    assert!(written == numbers.as_bytes(), "wrong data:\n{output}");
    assert!(rest.iter().all(|byte| *byte == 0));
    let expected = format!("READ-BACK {NUMBERS_SUM}");
    assert!(output.contains(&expected), "no {expected}:\n{output}");
}

/// Prints the size of the disk, writes to it, and reads from the position at which the server
/// closes the connection. Then reads the written data, and continues.
const NETWORK_SCRIPT: &str = "busybox mount -t sysfs sys /sys; \
    echo SECTORS $(cat /sys/block/vdb/size); \
    echo KILN | dd of=/dev/vdb bs=512 seek=8 conv=fsync,sync 2>/dev/null && echo WRITTEN; \
    dd if=/dev/vdb of=/dev/null bs=512 skip=16384 count=1 || echo ENDED; \
    echo 3 >/proc/sys/vm/drop_caches; \
    dd if=/dev/vdb of=/dev/null bs=512 skip=24576 count=1 || echo STILL ENDED; \
    ls /bin >/dev/null && echo ALIVE";

#[test]
#[ignore = "needs a lab host"]
fn a_disk_can_be_a_network_block_device() {
    let refusal = |path: &Path| {
        let mut spec = spec_with_root();
        spec.disks.push(DiskSpec::new(path));
        spec.name_devices();
        PausedMachine::new(spec, None).unwrap_err().code()
    };
    let path = NetworkBlockDevice::path();
    let mut device = NetworkBlockDevice::new();
    // There is no server yet.
    assert_eq!(refusal(path), ErrorCode::DiskEmpty);
    // The server closes the connection at a read of the middle of the disk.
    let served = device.serve(16 << 20, 8 << 20);

    // Another program has exclusive access, as with a mounted device.
    let mut options = OpenOptions::new();
    let claim = options.read(true).custom_flags(O_EXCL).open(path).unwrap();
    assert_eq!(refusal(path), ErrorCode::DiskInUse);
    drop(claim);

    let mut spec = spec_with_root();
    spec.disks.push(DiskSpec::new(path));
    let output = run_script(spec, NETWORK_SCRIPT);
    for expected in ["SECTORS 32768", "WRITTEN", "ENDED", "STILL ENDED", "ALIVE"] {
        let expected = format!("\n{expected}\r\n");
        assert!(output.contains(&expected), "no {expected:?}:\n{output}");
    }
    assert!(output.contains("dd: /dev/vdb: I/O error"), "{output}");
    let served = served.lock().unwrap();
    assert_eq!(&served.content[4096..4102], b"KILN\n\0");
    assert!(served.flush_count > 0);
    // The device is free after the VM has stopped.
    let claim = options.open(path).unwrap();
    drop((claim, device));
}
