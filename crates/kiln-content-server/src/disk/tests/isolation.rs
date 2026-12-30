//! Tests of what one VM can do to the others.

use std::os::unix::fs::{FileExt, PermissionsExt};
use std::thread;

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

use super::*;
use crate::gate::LIMIT;

#[test]
fn a_vm_cannot_change_the_cache_file() {
    let cache = cache();
    // This is the mode of a file from `memfd_create`.
    assert_eq!(
        cache.metadata().unwrap().permissions().mode() & 0o777,
        0o777
    );
    let image = Image::new(cache, settings(2), Arc::new(Numbered::default())).unwrap();
    let (_vm, file) = attach(&image);
    assert!(file.write_at(&[1], 0).is_err());
    assert!(file.set_len(0).is_err());
    // Another user cannot open the file for writing through `/proc`.
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o755);
}

#[test]
fn the_server_does_not_open_files_of_a_vm() {
    let image = image(2, Numbered::default());
    let vm = connect(&image);
    let file = cache();
    // An attempt to open several files would end the connection.
    vm.say_with_files(HELLO, &[file.as_fd(), file.as_fd()]);
    assert!(matches!(vm.hear(), ServerMessage::Welcome { .. }));
}

#[test]
fn vms_take_turns() {
    let (gate, starts) = Gate::new();
    let source = Arc::new(Numbered {
        ready: vec![99],
        gate: Some(gate),
        ..Numbered::default()
    });
    let image = Image::new(cache(), settings(100), Arc::<Numbered>::clone(&source)).unwrap();
    let ((greedy, _), (modest, _)) = (attach(&image), attach(&image));
    for vm in [&greedy, &modest] {
        // The image knows the VM after this report.
        assert_eq!(hear_ready(vm, 1), [99]);
    }
    let next = || starts.recv_timeout(LIMIT).unwrap();
    want(&greedy, 0..90);
    // These two fetches start concurrently, in any order.
    assert_eq!(BTreeSet::from([next(), next()]), BTreeSet::from([0, 1]));
    // Both VMs want the pieces 3 and 4.
    want(&modest, 3..5);
    want(&modest, 95..97);
    while lock(&source.waited).len() < 92 {
        thread::yield_now();
    }
    let gate = source.gate.as_ref().unwrap();
    let mut started = Vec::new();
    for finished in [0, 1, 3, 2, 4, 5, 95, 6] {
        gate.release(finished);
        started.push(next());
    }
    assert_eq!(started, [3, 2, 4, 5, 95, 6, 96, 7]);
}

#[test]
fn the_requests_of_a_vm_end_with_it() {
    let (source, starts) = gated();
    let image = Image::new(cache(), settings(100), Arc::<Numbered>::clone(&source)).unwrap();
    let ((first, _), (second, _)) = (attach(&image), attach(&image));
    want(&first, 0..90);
    for _ in 0..2 {
        assert!(starts.recv_timeout(LIMIT).unwrap() < 2);
    }
    first.disconnect();
    first.end().unwrap();
    want(&second, 50..51);
    source.gate.as_ref().unwrap().release(0);
    assert_eq!(starts.recv_timeout(LIMIT).unwrap(), 50);
}

#[test]
fn a_vm_cannot_change_the_file_flags_of_others() {
    let image = image(2, Numbered::default());
    let ((_first, file), (_second, other)) = (attach(&image), attach(&image));
    fcntl_setfl(&file, fcntl_getfl(&file).unwrap() | OFlags::NONBLOCK).unwrap();
    assert!(!fcntl_getfl(&other).unwrap().contains(OFlags::NONBLOCK));
}
