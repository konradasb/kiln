use std::io::{Read, Write, pipe};
use std::os::fd::AsRawFd;
use std::time::Duration;

use kiln_fork::fork;
use kiln_fork::port_channel::{Handover, RightReceiver};
use kiln_units::{ByteSize, GuestAddress};

use super::*;
use crate::{Backing, RamRange};

const LAYOUT: [RamRange; 2] = [
    RamRange {
        start: GuestAddress::new(1 << 32),
        size: ByteSize::from_mib(1),
    },
    RamRange {
        start: GuestAddress::new(1 << 33),
        size: ByteSize::from_mib(2),
    },
];

fn memory() -> GuestMemory {
    GuestMemory::new(&LAYOUT, Backing::Private).unwrap()
}

/// Returns the first word of each region.
fn read(memory: &GuestMemory) -> [u64; 2] {
    LAYOUT.map(|range| memory.read(range.start).unwrap())
}

fn write(memory: &GuestMemory, values: [u64; 2]) {
    for (range, value) in LAYOUT.iter().zip(values) {
        memory.write(range.start, &value).unwrap();
    }
}

#[test]
fn copies_are_independent() {
    let memory = memory();
    write(&memory, [1, 2]);
    let sent = memory.copies_to_send().unwrap();
    write(&memory, [3, 4]);
    let copy = self::memory();
    write(&copy, [5, 6]);
    copy.replace_with_copies(&sent).unwrap();
    assert_eq!(read(&copy), [1, 2]);
    write(&copy, [7, 8]);
    assert_eq!(read(&memory), [3, 4]);
    assert!(!sent.is_mapped_from_files);
    copy.check_content().unwrap();
}

#[test]
fn the_children_of_another_process_inherit_the_copies() {
    let memory = memory();
    let (mut reader, mut writer) = pipe().unwrap();
    let handover = Handover::begin().unwrap();
    let kept = [writer.as_raw_fd()];
    // Each of the processes writes to its own copy.
    let grandchild = |copy: &GuestMemory| {
        let [first, second] = read(copy);
        write(copy, [9, 9]);
        u8::try_from(first * 10 + second).unwrap()
    };
    let child = || {
        let receiver = RightReceiver::connect().unwrap();
        let sent = SentMemory {
            rights: receiver.receive(Duration::from_secs(10)).unwrap(),
            is_mapped_from_files: false,
        };
        let copy = self::memory();
        copy.replace_with_copies(&sent).unwrap();
        for _ in 0..2 {
            let mut writer = &writer;
            // SAFETY: the new process uses only the memory and the pipe.
            let process = unsafe {
                fork(&kept, || {
                    writer.write_all(&[grandchild(&copy)]).unwrap();
                    0
                })
            };
            let process = process.unwrap();
            // The next process must not find the writes of this one.
            rustix::process::waitpid(Some(process), rustix::process::WaitOptions::empty()).unwrap();
        }
        0
    };
    // SAFETY: the child uses only the memory of this thread and the pipe.
    unsafe { fork(&kept, child) }.unwrap();
    writer.flush().unwrap();
    let mut sender = handover.end().unwrap();
    write(&memory, [1, 2]);
    let sent = memory.copies_to_send().unwrap();
    write(&memory, [3, 4]);
    sender.send(sent.rights).unwrap();
    let mut found = [0; 2];
    reader.read_exact(&mut found).unwrap();
    assert_eq!(found, [12, 12]);
    assert_eq!(read(&memory), [3, 4]);
}

#[test]
fn copies_must_match_the_layout() {
    let sent = memory().copies_to_send().unwrap();
    let larger = LAYOUT.map(|range| RamRange {
        size: ByteSize::from_mib(3),
        ..range
    });
    let larger = GuestMemory::new(&larger, Backing::Private).unwrap();
    larger.replace_with_copies(&sent).unwrap_err();
    let mut sent = sent;
    sent.rights.pop();
    memory().replace_with_copies(&sent).unwrap_err();
}

#[test]
fn memory_in_a_file_is_not_sent() {
    let memory = GuestMemory::new(&LAYOUT, Backing::Memfd).unwrap();
    memory.copies_to_send().unwrap_err();
}

#[test]
fn a_forked_process_does_not_inherit_excluded_memory() {
    let memory = memory();
    write(&memory, [1, 2]);
    // SAFETY: no other process uses the memory.
    unsafe { memory.keep_from_forks() }.unwrap();
    assert_eq!(read(&memory), [1, 2]);
}
