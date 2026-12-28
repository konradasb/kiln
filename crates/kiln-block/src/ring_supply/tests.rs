use std::fs::File;
use std::thread;

use io_uring::opcode;
use kiln_confinement::ThreadKind;

use super::*;
use crate::disk_ring::DiskFile;

/// The number of entries of the rings.
const SIZE: u16 = 8;

/// Runs a function in a confined thread with this supply and an open file.
fn in_confined_thread(
    supply: RingSupply,
    kind: ThreadKind,
    test: impl FnOnce(&RingSupply, &File) + Send + 'static,
) {
    let file = File::open("/dev/null").unwrap();
    let thread = thread::spawn(move || {
        supply.confine(&Confinement::new(kind).unwrap()).unwrap();
        test(&supply, &file);
    });
    thread.join().unwrap();
}

/// Reads from the file of a ring.
fn read(queues: &mut KernelQueues) {
    let entry = opcode::Readv::new(DiskFile::Base.registered(), std::ptr::null(), 0).build();
    // SAFETY: the entry contains no addresses.
    assert!(unsafe { queues.push(&entry) });
    queues.submit().unwrap();
    let completion = loop {
        match queues.next_completion() {
            Some(completion) => break completion,
            None => thread::yield_now(),
        }
    };
    assert_eq!(completion.result, 0);
}

#[test]
fn a_supply_without_a_server_ends_with_the_confinement() {
    let supply = RingSupply::until_confinement();
    let file = File::open("/dev/null").unwrap();
    read(&mut supply.create(&[file.as_fd()], SIZE).unwrap());
    in_confined_thread(supply, ThreadKind::Control, |supply, file| {
        assert!(!supply.has_rings());
        let error = supply.create(&[file.as_fd()], SIZE).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
    });
}

#[test]
fn a_confined_thread_receives_rings_from_the_server() {
    let supply = RingSupply::with_server().unwrap();
    in_confined_thread(supply, ThreadKind::HotplugControl, |supply, file| {
        for _ in 0..3 {
            let mut rings: Vec<_> = (0..4)
                .map(|_| supply.create(&[file.as_fd()], SIZE).unwrap())
                .collect();
            rings.iter_mut().for_each(read);
        }
    });
}

#[test]
fn the_server_survives_invalid_messages() {
    let supply = RingSupply::with_server().unwrap();
    in_confined_thread(supply, ThreadKind::HotplugControl, |supply, file| {
        let server = supply.server.as_ref().unwrap();
        let file = file.as_fd();
        let ring = Message::Ring { token: 1, size: 1 };
        // No file, a second listener, and a file that is no socket.
        send(server, ring, &[]).unwrap();
        send(server, Message::Listener, &[file]).unwrap();
        for _ in 0..100 {
            send(server, ring, &[file]).unwrap();
        }
        // A call without a message.
        // SAFETY: the kernel does not execute the call.
        let result = unsafe {
            libc::syscall(
                libc::SYS_io_uring_setup,
                8_u64,
                std::ptr::null::<RingDescription>(),
            )
        };
        assert_eq!(result, -1);
        assert_eq!(io::Error::last_os_error().kind(), ErrorKind::InvalidInput);
        // More entries than the kernel permits.
        assert!(supply.create(&[file], u16::MAX).is_err());
        read(&mut supply.create(&[file], SIZE).unwrap());
    });
}

#[test]
fn a_child_uses_the_server_after_an_invalid_message_of_its_parent() {
    let supply = RingSupply::with_server().unwrap();
    in_confined_thread(supply, ThreadKind::ForkingControl, |supply, file| {
        let child = supply.for_child().unwrap();
        let server = supply.server.as_ref().unwrap();
        send_with_files(server, &[7; 100], &[file.as_fd()]).unwrap();
        for _ in 0..3 {
            read(&mut child.create(&[file.as_fd()], SIZE).unwrap());
        }
        assert!(supply.create(&[file.as_fd()], SIZE).is_err());
    });
}
