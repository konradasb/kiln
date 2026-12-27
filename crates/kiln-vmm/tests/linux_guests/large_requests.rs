//! Disk requests of Linux with many data buffers.

use std::fs::File;

use kiln_spec::DiskSpec;

use crate::machine::{run_script, spec_with_root};
use crate::scratch_file::ScratchFile;

/// The number of requests in each direction.
const REQUESTS: u64 = 64;

/// The size of a request in KiB.
const REQUEST_KIB: u64 = 512;

/// Reads and writes a disk without the page cache, and prints the number of requests that the
/// driver sent.
///
/// The buffer is a file on a tmpfs. Its even pages are allocated before its odd pages, so that
/// adjacent pages have no adjacent addresses, and each page needs a data buffer of its own.
fn script() -> String {
    // fio allocates one more page than the size of a request.
    let pages = REQUEST_KIB / 4 + 2;
    let last = pages - 1;
    let size = REQUESTS * REQUEST_KIB;
    format!(
        "busybox mount -t proc proc /proc; busybox mount -t sysfs sys /sys; \
        busybox mount -t tmpfs tmpfs /tmp; \
        for page in $(busybox seq 0 2 {last}) $(busybox seq 1 2 {last}); do \
        dd if=/dev/zero of=/tmp/buffer bs=4k count=1 seek=$page conv=notrunc 2>/dev/null; done; \
        set -- $(cat /sys/block/vdb/stat); reads=$1; writes=$5; \
        for direction in read write; do \
        fio --name=x --filename=/dev/vdb --rw=$direction --bs={REQUEST_KIB}k --size={size}k \
        --direct=1 --ioengine=psync --iomem=mmapshared:/tmp/buffer >/dev/null && \
        echo FINISHED $direction; done; \
        set -- $(cat /sys/block/vdb/stat); echo REQUESTS $(($1 - reads)) $(($5 - writes))"
    )
}

#[test]
#[ignore = "needs a lab host"]
fn linux_does_not_split_requests_with_scattered_buffers() {
    let scratch = ScratchFile::new("large-requests");
    let size = REQUESTS * REQUEST_KIB * 1024;
    File::create(scratch.path()).unwrap().set_len(size).unwrap();
    let mut spec = spec_with_root();
    spec.disks.push(DiskSpec::new(scratch.path()));
    let output = run_script(spec, &script());
    // Without `VIRTIO_BLK_F_SEG_MAX`, Linux sends 128 requests for each of these.
    let requests = format!("REQUESTS {REQUESTS} {REQUESTS}");
    for expected in ["FINISHED read", "FINISHED write", &requests] {
        assert!(output.contains(expected), "no {expected}:\n{output}");
    }
}
