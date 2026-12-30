//! Tests of requests whose memory has not been loaded yet.

use kiln_memory::{MemoryError, RamRange, WithheldMemory};

use super::*;

#[test]
#[ignore = "needs a lab host"]
fn a_write_waits_for_withheld_memory_and_fails_if_it_is_lost() {
    // Behind the other memory of the driver, and across a page boundary.
    const LATE: u64 = 0x20_0000;
    let image = Image::new();
    let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
    let late = RamRange {
        start: GuestAddress::new(LATE),
        size: ByteSize::from_mib(2),
    };
    let withheld = WithheldMemory::new(&guest.memory, &[late]).unwrap();
    guest.memory.declare_withheld();
    let header = [WRITE.to_le_bytes(), [0; 4], [0; 4], [0; 4]].concat();
    guest.write(DATA, &header);
    // A write with available data succeeds.
    guest.write(DATA + 0x1000, &[0xaa; SECTOR]);
    guest.ask(0, &[(DATA, 16), (DATA + 0x1000, 512)], &[(DATA + 0xfff, 1)]);
    guest.answers(0, 1);
    assert_eq!(guest.read(DATA + 0xfff, 1), [DONE]);
    let before = fs::read(&image.0).unwrap();
    assert_eq!(before[..SECTOR], [0xaa; SECTOR]);

    let memory = guest.memory.clone();
    let host = thread::spawn(move || {
        while withheld.take_wanted().is_none() {
            thread::sleep(Duration::from_millis(1));
        }
        let cause = io::Error::other("removed by the test");
        memory.declare_lost(Arc::new(MemoryError::Host {
            action: "find",
            size: late.size,
            source: cause,
        }));
        // The lost data reads as zeros.
        drop(withheld);
    });
    guest.ask(0, &[(DATA, 16), (LATE + 0xe00, 1024)], &[(DATA + 0xfff, 1)]);
    guest.answers(0, 1);
    host.join().unwrap();
    assert_eq!(guest.read(DATA + 0xfff, 1), [FAILED]);
    assert!(fs::read(&image.0).unwrap() == before);
}
