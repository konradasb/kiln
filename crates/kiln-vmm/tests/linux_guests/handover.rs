//! The end of a migration, in which the source waits for the last reply of the destination.

use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_vmm::{Action, MigrationTarget, StopReason, Vm, VmState};
use serde_json::json;

use crate::migration::{LONG_PAUSE, connection, moved, receive, with_disk};
use crate::overlays::{empty_disk, start};
use crate::shares::wait_until;
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// What the source receives at the end of a handover.
enum LastReply {
    /// The reply of the destination, which is late.
    Late,
    /// The end of the connection.
    Lost,
}

/// Returns the other end of a connection to `destination` that withholds the last reply until
/// `end` receives a message.
fn connection_with_last_reply(destination: UnixStream, end: Receiver<LastReply>) -> UnixStream {
    let (source, relay) = UnixStream::pair().unwrap();
    let (mut messages, mut received) =
        (relay.try_clone().unwrap(), destination.try_clone().unwrap());
    thread::spawn(move || io::copy(&mut messages, &mut received));
    thread::spawn(move || {
        let mut relay = relay;
        for reply in BufReader::new(destination).lines() {
            let reply = reply.unwrap();
            if reply.contains("taken-over") && matches!(end.recv(), Ok(LastReply::Lost)) {
                break;
            }
            writeln!(relay, "{reply}").unwrap();
        }
        relay.shutdown(Shutdown::Both).unwrap();
    });
    source
}

/// Waits until a VM is released to its destination.
fn wait_for_release(source: &mut Vm) {
    let deadline = Instant::now() + LONG_PAUSE;
    while !source.is_released() {
        assert!(Instant::now() < deadline, "the VM is not released");
        thread::sleep(Duration::from_millis(1));
        source.take_events();
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_cannot_be_paused_during_the_handover() {
    let disk = empty_disk("late-pause");
    let directory = Directory::new("late-pause-vm");
    let at = |name: &str| directory.0.join(name);
    let mut source = start(with_disk(disk.path(), &at("first")));
    let (end, connection) = UnixStream::pair().unwrap();
    let (last_reply, receiver) = mpsc::channel();
    let relayed = OwnedFd::from(connection_with_last_reply(end, receiver)).into();
    let target = MigrationTarget::new(relayed, LONG_PAUSE).unwrap();
    let overrides = moved(&at("second"));
    let destination = thread::spawn(|| receive(connection, overrides));
    source.save(target).unwrap();
    wait_for_release(&mut source);
    let error = source.act(Action::Pause).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotInProgress, "{error}");
    let destination = destination.join().unwrap().unwrap();
    assert_eq!(destination.state(), VmState::Running);

    // The guest may have to continue here if the outcome is unknown.
    last_reply.send(LastReply::Lost).unwrap();
    let error = outcome(&mut source).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
    source.act(Action::Pause).unwrap();
}

#[test]
#[ignore = "needs a lab host"]
fn a_source_without_a_reply_leaves_its_disks_alone() {
    let disk = empty_disk("unanswered-migration");
    let directory = Directory::new("unanswered-migration-vm");
    let at = |name: &str| directory.0.join(name);
    let sector = || fs::read(disk.path()).unwrap()[..3].to_vec();
    // The guest always has a write to the first sector in its queue, which the rate limit delays.
    let mut spec = with_disk(disk.path(), &at("first"));
    spec.disks[1].rate_limit = Some(serde_json::from_value(json!({ "operations": 4 })).unwrap());
    let mut source = start(spec);
    let write = "busybox dd bs=512 count=1 conv=sync oflag=direct of=/dev/vdb 2>/dev/null";
    let load = format!(
        "(while [ ! -e /tmp/end ]; do echo old | {write}; done; echo >/tmp/ended) >/dev/null 2>&1 &"
    );
    ask(&at("first"), &load);
    wait_until("the write of the guest", || sector() == b"old");

    let (end, connection) = UnixStream::pair().unwrap();
    let (last_reply, receiver) = mpsc::channel();
    let relayed = OwnedFd::from(connection_with_last_reply(end, receiver)).into();
    let target = MigrationTarget::new(relayed, LONG_PAUSE).unwrap();
    let overrides = moved(&at("second"));
    let destination = thread::scope(|scope| {
        let destination = scope.spawn(|| {
            let vm = receive(connection, overrides).unwrap();
            let end = "echo >/tmp/end; while [ ! -e /tmp/ended ]; do busybox sleep 0.1; done";
            ask(&at("second"), &format!("{end}; echo new | {write}"));
            assert_eq!(sector(), b"new");
            last_reply.send(LastReply::Lost).unwrap();
            vm
        });
        source.save(target).unwrap();
        let error = outcome(&mut source).unwrap_err();
        assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
        destination.join().unwrap()
    });

    // The write in the queue of the source must not reach the disk of the destination.
    assert_eq!(source.state(), VmState::Paused);
    // The guest may have to continue here, for which a deadline can need an extension.
    source.check_settings_can_change().unwrap();
    let error = source.act(Action::Resume).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
    thread::sleep(Duration::from_secs(1));
    assert_eq!(sector(), b"new");
    let (target, _connection) = self::connection(LONG_PAUSE);
    let error = source.save(target).unwrap_err();
    assert_eq!(error.code(), ErrorCode::MigrationOutcomeUnknown, "{error}");
    assert_eq!(source.state(), VmState::Paused);

    // Without the destination, the guest continues on the source.
    drop(destination);
    source.act(Action::Resume).unwrap();
    wait_until("the write of the guest", || sector() == b"old");
}

/// The VM would otherwise stop for another reason than its migration. A client that waits for the
/// migration would receive no answer, and `kiln start` would run a second copy of the guest.
#[test]
#[ignore = "needs a lab host"]
fn a_vm_that_ends_during_the_handover_waits_for_the_reply() {
    let kill: fn(&mut Vm) = Vm::kill;
    let pass_deadline: fn(&mut Vm) = |vm| {
        let deadline = json!({ "after_ms": 1, "action": "stop" });
        let deadline = serde_json::from_value(deadline).unwrap();
        vm.change_deadline(deadline).unwrap();
        while vm.state() != VmState::Stopped {
            vm.take_events();
        }
    };
    for (name, end_vm, last_reply, reason) in [
        ("kill", kill, LastReply::Late, StopReason::Migrated),
        ("lost", kill, LastReply::Lost, StopReason::Killed),
        ("time", pass_deadline, LastReply::Late, StopReason::Migrated),
        ("late", pass_deadline, LastReply::Lost, StopReason::Deadline),
    ] {
        let disk = empty_disk(&format!("ended-{name}"));
        let directory = Directory::new(&format!("ended-{name}-vm"));
        let at = |name: &str| directory.0.join(name);
        let mut source = start(with_disk(disk.path(), &at("first")));
        let (end, connection) = UnixStream::pair().unwrap();
        let (sender, receiver) = mpsc::channel();
        let relayed = OwnedFd::from(connection_with_last_reply(end, receiver)).into();
        let target = MigrationTarget::new(relayed, LONG_PAUSE).unwrap();
        let overrides = moved(&at("second"));
        let destination = thread::spawn(|| receive(connection, overrides));
        source.save(target).unwrap();
        wait_for_release(&mut source);
        let destination = destination.join().unwrap().unwrap();

        let is_lost = matches!(last_reply, LastReply::Lost);
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            sender.send(last_reply)
        });
        end_vm(&mut source);
        assert_eq!(source.stop_cause().unwrap().reason, reason, "{name}");
        let outcome = source.take_snapshot_outcome().unwrap();
        let code = outcome.err().map(|error| error.code());
        let expected = is_lost.then_some(ErrorCode::MigrationOutcomeUnknown);
        assert_eq!(code, expected, "{name}");
        assert_eq!(destination.state(), VmState::Running, "{name}");
    }
}
