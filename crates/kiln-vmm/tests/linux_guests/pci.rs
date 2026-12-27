//! The PCI bus, and its virtio device that every machine has.

use crate::machine::{run_script, spec_with_root};

#[test]
#[ignore = "needs a lab host"]
fn linux_reads_random_numbers_from_a_virtio_device() {
    let output = run_script(
        spec_with_root(),
        "dd if=/dev/hwrng bs=64 count=100 iflag=fullblock 2>/dev/null | busybox wc -c",
    );
    for expected in ["[1af4:1044]", "\n6400\r\n"] {
        assert!(output.contains(expected), "no {expected:?} in:\n{output}");
    }
}
