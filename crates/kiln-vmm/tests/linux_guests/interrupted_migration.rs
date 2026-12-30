//! Migrations whose connection ends at a certain message, as after a crash of one of the processes
//! or a failure of the network. Exactly one side can continue with the guest, with all of its data.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::thread;

use kiln_error_codes::ErrorCode;
use kiln_image::{Image, ImageAccess};
use kiln_spec::DiskSpec;
use kiln_vmm::{Action, MigrationTarget, VmState};
use serde_json::Value;

use crate::copied_overlays::{Files, copying};
use crate::lazy_restore::SUM;
use crate::migration::{LONG_PAUSE, moved, receive};
use crate::overlays::{empty_disk, serving, start};
use crate::saved_disks::{change, content};
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// Writes a file in the guest memory, random data and zeros to the disk with a persistent overlay,
/// and random data to the disk with a temporary one.
const FILL: &str = "busybox dd if=/dev/urandom of=/tmp/file bs=1M count=4 2>/dev/null; \
                    busybox dd if=/dev/urandom of=/dev/vdb bs=1M seek=8 count=2 2>/dev/null; \
                    busybox dd if=/dev/zero of=/dev/vdb bs=1M seek=47 count=1 2>/dev/null; \
                    busybox dd if=/dev/urandom of=/dev/vdc bs=64k count=1 2>/dev/null; \
                    busybox sync";

/// Prints the checksums of both disks after the first MiB of the first one.
const SUM_OF_DISKS: &str = "echo 3 >/proc/sys/vm/drop_caches; \
                            busybox dd if=/dev/vdb bs=1M skip=1 2>/dev/null | busybox md5sum; \
                            busybox md5sum </dev/vdc";

/// The end of a connection. The message is the first with its name.
#[derive(Clone, Copy, Debug)]
enum Cut {
    /// Directly before this message of the source.
    Before(&'static str),
    /// In the middle of this message of the source or of its data.
    During(&'static str),
    /// Directly before this message of the destination.
    BeforeReply(&'static str),
}

/// The side that has the guest after the end of the connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Owner {
    /// The guest continues on the source without an action of the user.
    Source,
    /// The source does not know whether the destination has the guest. It does not.
    PausedSource,
    /// The guest runs on the destination, but the source does not know it.
    Destination,
}

/// The cuts for a copied overlay.
const CUTS_OF_COPY: [(Cut, Owner); 5] = [
    (Cut::During("sectors"), Owner::Source),
    (Cut::During("zero-sectors"), Owner::Source),
    (Cut::Before("sync"), Owner::Source),
    (Cut::During("sync"), Owner::Source),
    (Cut::BeforeReply("synced"), Owner::Source),
];

/// The cuts for all migrations.
const CUTS: [(Cut, Owner); 14] = [
    (Cut::Before("outline"), Owner::Source),
    (Cut::During("outline"), Owner::Source),
    (Cut::BeforeReply("accepted"), Owner::Source),
    (Cut::Before("pages"), Owner::Source),
    (Cut::During("pages"), Owner::Source),
    (Cut::Before("state"), Owner::Source),
    (Cut::During("state"), Owner::Source),
    (Cut::Before("disk"), Owner::Source),
    (Cut::During("data"), Owner::Source),
    (Cut::Before("end"), Owner::Source),
    (Cut::BeforeReply("received"), Owner::Source),
    (Cut::Before("released"), Owner::PausedSource),
    (Cut::During("released"), Owner::PausedSource),
    (Cut::BeforeReply("taken-over"), Owner::Destination),
];

/// Returns the length of the data after a message.
fn data_length(message: &Value) -> u64 {
    let Some((name, fields)) = message
        .as_object()
        .and_then(|message| message.iter().next())
    else {
        return 0;
    };
    let total = |unit| {
        let parts = fields["parts"].as_array().unwrap().iter();
        parts.map(|part| part[1].as_u64().unwrap()).sum::<u64>() * unit
    };
    match &**name {
        "outline" | "state" | "data" => fields["bytes"].as_u64().unwrap(),
        "pages" => total(1),
        "sectors" => total(512),
        _ => 0,
    }
}

/// Forwards messages until the message with this name, of which it forwards the first half if
/// `includes_half` is set. Returns whether this message arrived.
fn forward(
    from: &UnixStream,
    mut to: &UnixStream,
    name: Option<&str>,
    includes_half: bool,
) -> bool {
    let mut input = BufReader::new(from);
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).unwrap_or(0) == 0 {
            return false;
        }
        let message: Value = serde_json::from_str(&line).unwrap();
        let data = data_length(&message);
        let is_last = name.is_some_and(|name| message.get(name).is_some());
        let length = u64::try_from(line.len()).unwrap() + data;
        let length = match (is_last, includes_half) {
            (true, false) => return true,
            (true, true) => length / 2,
            (false, _) => length,
        };
        let mut whole = line.as_bytes().chain((&mut input).take(data)).take(length);
        // The receiver can have given up.
        let sent = io::copy(&mut whole, &mut to).and_then(|_| to.flush());
        if is_last || sent.is_err() {
            return is_last;
        }
    }
}

/// Returns the other end of a connection to `destination` that ends at `cut`. The receiver gets a
/// message then.
fn cut_connection(destination: UnixStream, cut: Cut) -> (UnixStream, Receiver<()>) {
    let (source, relay) = UnixStream::pair().unwrap();
    let (message, includes_half, reply) = match cut {
        Cut::Before(name) => (Some(name), false, None),
        Cut::During(name) => (Some(name), true, None),
        Cut::BeforeReply(name) => (None, false, Some(name)),
    };
    let (sender, is_cut) = mpsc::channel();
    let ends = [&relay, &destination].map(|end| end.try_clone().unwrap());
    let other_sender = sender.clone();
    let transfer =
        move |from: &UnixStream, to: &UnixStream, name, includes_half, sender: mpsc::Sender<()>| {
            if forward(from, to, name, includes_half) {
                sender.send(()).unwrap();
            }
            for end in [from, to] {
                let _ = end.shutdown(Shutdown::Both);
            }
        };
    let [other_relay, other_destination] = ends;
    thread::spawn(move || transfer(&relay, &destination, message, includes_half, sender));
    thread::spawn(move || transfer(&other_destination, &other_relay, reply, false, other_sender));
    (source, is_cut)
}

/// Migrates a guest again and again over connections that end at `cuts`. `copies_overlay` selects
/// whether the destination gets a copy of the persistent overlay, or uses the same file.
fn check(files: &Files, cuts: &[(Cut, Owner)], copies_overlay: bool) {
    let mut spec = files.spec("vm0");
    let mut temporary = DiskSpec::new(files.at("base"));
    temporary.temporary_overlay = Some(files.at(""));
    spec.disks.push(temporary);
    let mut vm = start(spec);
    let mut name = "vm0".to_owned();
    ask(&files.at(&name), FILL);
    let sums = [SUM, SUM_OF_DISKS].map(|sum| ask(&files.at(&name), sum));

    for (number, (cut, owner)) in cuts.iter().enumerate() {
        println!("{cut:?}");
        let next = format!("vm{}", number + 1);
        let text = format!("round{number:02}");
        change(&files.at(&name), &text);

        let (end, connection) = UnixStream::pair().unwrap();
        let (relayed, is_cut) = cut_connection(end, *cut);
        let target = MigrationTarget::new(OwnedFd::from(relayed).into(), LONG_PAUSE).unwrap();
        let (target, overrides) = if copies_overlay {
            (copying(target), files.moved(&next))
        } else {
            (target, moved(&files.at(&next)))
        };
        let (error, arrived) = thread::scope(|scope| {
            let destination = scope.spawn(|| receive(connection, overrides));
            vm.save(target).unwrap();
            (outcome(&mut vm).unwrap_err(), destination.join().unwrap())
        });
        is_cut.recv().unwrap();

        let expected = match owner {
            Owner::Source => (ErrorCode::MigrationInterrupted, VmState::Running),
            _ => (ErrorCode::MigrationOutcomeUnknown, VmState::Paused),
        };
        assert_eq!((error.code(), vm.state()), expected, "{cut:?}: {error}");
        if *owner == Owner::Destination {
            let arrived = arrived.unwrap();
            assert_eq!(arrived.state(), VmState::Running);
            if !copies_overlay {
                // The destination has locked the overlay.
                vm.act(Action::Resume).unwrap_err();
            }
            (vm, name) = (arrived, next);
        } else {
            arrived.unwrap_err();
            assert!(!files.overlay(&next).exists(), "{cut:?}");
            if *owner == Owner::PausedSource {
                vm.act(Action::Resume).unwrap();
            }
        }
        let socket = files.at(&name);
        assert_eq!(content(&socket), text, "{cut:?}");
        assert_eq!(
            [SUM, SUM_OF_DISKS].map(|sum| ask(&socket, sum)),
            sums,
            "{cut:?}"
        );
        change(&socket, "goes_on");
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_survives_the_end_of_a_connection() {
    check(&Files::new("cut-shared"), &CUTS, false);
}

#[test]
#[ignore = "needs a lab host"]
fn an_overlay_survives_the_end_of_a_connection() {
    let cuts = [&CUTS_OF_COPY[..], &CUTS].concat();
    check(&Files::new("cut-copy"), &cuts, true);
}

/// The guest may still have to continue on the destination, which needs all disks.
#[test]
#[ignore = "needs a lab host"]
fn a_source_that_lacks_one_disk_locks_none() {
    let directory = Directory::new("partly-locked");
    let at = |name: &str| directory.0.join(name);
    let disks = ["partly-locked-1", "partly-locked-2"].map(empty_disk);
    let mut spec = serving(disks[0].path(), Path::new("/unused"), &at("vm0"));
    spec.disks[1].overlay = None;
    spec.disks.push(DiskSpec::new(disks[1].path().to_owned()));
    let mut vm = start(spec);

    let (end, connection) = UnixStream::pair().unwrap();
    let (relayed, _is_cut) = cut_connection(end, Cut::BeforeReply("taken-over"));
    let target = MigrationTarget::new(OwnedFd::from(relayed).into(), LONG_PAUSE).unwrap();
    let overrides = moved(&at("vm1"));
    let destination = thread::spawn(|| receive(connection, overrides));
    vm.save(target).unwrap();
    let error = outcome(&mut vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
    drop(destination.join().unwrap().unwrap());

    let lock = |number: usize| Image::open(disks[number].path(), ImageAccess::ReadWrite);
    let second = lock(1).unwrap();
    vm.act(Action::Resume).unwrap_err();
    drop(lock(0).unwrap());
    drop(second);
    vm.act(Action::Resume).unwrap();
    for number in [0, 1] {
        lock(number).unwrap_err();
    }
    change(&at("vm0"), "goes_on");
}
