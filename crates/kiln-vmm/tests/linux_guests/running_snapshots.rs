//! Guests that run while their disks are copied to a snapshot.

use std::fs::File;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use kiln_error_codes::ErrorCode;
use kiln_snapshot::{DiskContents, SnapshotId};
use kiln_spec::{OnReboot, OnStop, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{Action, ActionError, StopReason, Vm, VmState};
use serde_json::json;

use crate::overlays::start;
use crate::saved_disks::{DISK, change, content, restore, temporary};
use crate::scratch_file::ScratchFile;
use crate::snapshots::{Directory, outcome};
use crate::vsock::ask;

/// The size in MiB of the data that prolongs the copy of the second disk. A synchronization of this
/// data takes hundreds of milliseconds on the lab host.
const FILL_MIB: u32 = 64;

/// The maximum size in MiB of this data, for hosts with faster storage.
const MAX_FILL_MIB: u32 = FILL_MIB << 3;

/// The maximum number of attempts to end a guest during a copy. A busy host can delay the end of
/// the guest beyond the end of the copy, whatever the size of the data.
const MAX_ATTEMPTS: u32 = 20;

/// A VM with much data on its second disk.
pub(crate) struct Filled {
    pub(crate) vm: Vm,
    pub(crate) socket: PathBuf,
    /// The directory of the overlay and the socket. It is dropped after the VM.
    _directory: Directory,
    _base: ScratchFile,
}

impl Filled {
    fn new(name: &str) -> Self {
        Self::with(name, |_| {})
    }

    /// Returns such a VM, whose spec is changed by this function.
    pub(crate) fn with(name: &str, change_spec: impl FnOnce(&mut VmSpec)) -> Self {
        let base = ScratchFile::new(&format!("{name}-base"));
        let file = File::create(base.path()).unwrap();
        file.set_len(u64::from(MAX_FILL_MIB + 1) << 20).unwrap();
        let directory = Directory::on_storage(name);
        let socket = directory.0.join("socket");
        let mut spec = temporary(base.path(), &directory.0, &socket);
        spec.lifecycle.on_stop = Some(OnStop::Stay);
        spec.lifecycle.on_reboot = OnReboot::Restart;
        change_spec(&mut spec);
        let vm = start(spec);
        change(&socket, "before_");
        let filled = Self {
            vm,
            socket,
            _directory: directory,
            _base: base,
        };
        filled.fill(FILL_MIB);
        filled
    }

    /// Starts a snapshot, and returns when the guest has resumed. The disk is not copied yet.
    pub(crate) fn begin(&mut self, name: &str, parent: Option<SnapshotId>) -> Directory {
        let directory = Directory::on_storage(name);
        // A paused VM can be resumed only after the snapshot contains its memory.
        self.vm.act(Action::Pause).unwrap();
        self.vm.save(directory.files_with_disk(parent)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(60);
        while self.vm.act(Action::Resume).is_err() {
            assert!(Instant::now() < deadline, "the memory is not copied");
            thread::sleep(Duration::from_millis(1));
            self.vm.take_events();
        }
        assert!(self.vm.take_snapshot_outcome().is_none());
        directory
    }

    /// Starts a snapshot, and ends the guest with this command during the copy of the disk. On
    /// a host with fast storage, the copy can be complete before the guest ends. In this case, the
    /// function tries again, with more data up to the limit.
    fn end_during_copy(&mut self, command: &str) -> Directory {
        for attempt in 1.. {
            let saved = self.begin(&format!("{command}-copy-{attempt}"), None);
            let reboots = self.vm.reboot_count();
            // The connection can end before the response.
            ask(
                &self.socket,
                &format!("(busybox usleep 20000; busybox {command} -f) >/dev/null 2>&1 &"),
            );
            let deadline = Instant::now() + Duration::from_secs(60);
            while self.vm.state() == VmState::Running && self.vm.reboot_count() == reboots {
                assert!(Instant::now() < deadline, "the guest has not ended");
                thread::sleep(Duration::from_millis(1));
                self.vm.take_events();
            }
            if self.vm.state() == VmState::Paused {
                return saved;
            }
            outcome(&mut self.vm).unwrap();
            if self.vm.state() == VmState::Stopped {
                self.vm.act(Action::Start).unwrap();
            }
            assert!(attempt < MAX_ATTEMPTS, "the copy of the disk is too fast");
            self.fill(FILL_MIB.saturating_mul(1 << attempt).min(MAX_FILL_MIB));
        }
        unreachable!("the loop ends with a return or a panic");
    }

    /// Writes data after the first MiB of the second disk, which prolongs the copy.
    fn fill(&self, size_mib: u32) {
        let command = format!(
            "busybox dd if=/dev/zero of=/dev/vdb bs=1M seek=1 count={size_mib} oflag=direct 2>&1"
        );
        assert!(ask(&self.socket, &command).ends_with("exit 0\n"));
    }
}

/// Returns the beginning of the second disk of a VM that is restored from a snapshot.
fn restored_content(saved: &Directory, parents: &[&Directory]) -> String {
    let socket = saved.0.join("restored");
    let overrides = json!({ "name": "restored", "vsock": { "socket": socket } });
    let _vm = restore(saved, parents, overrides).unwrap();
    content(&socket)
}

#[test]
#[ignore = "needs a lab host"]
fn a_guest_writes_to_its_disk_during_the_copy() {
    let mut filled = Filled::new("running-copy");
    let saved = filled.begin("running-copy-snapshot", None);
    change(&filled.socket, "during_");
    assert_eq!(content(&filled.socket), "during_");

    let other = Directory::new("running-copy-other");
    let refused = filled.vm.save(other.files_with_disk(None)).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::SnapshotInProgress);
    let refused = filled.vm.resize_disk(DISK, ByteSize::from_mib(65));
    assert_eq!(refused.unwrap_err().code(), ErrorCode::SnapshotInProgress);
    filled.vm.act(Action::Pause).unwrap();
    filled.vm.act(Action::Resume).unwrap();

    let description = outcome(&mut filled.vm).unwrap();
    assert_eq!(filled.vm.state(), VmState::Running);
    assert_eq!(restored_content(&saved, &[]), "before_");

    // The next snapshot contains the writes of the guest during the copy.
    let next = Directory::on_storage("running-copy-next");
    let files = next.files_with_disk(Some(description.id));
    filled.vm.save(files).unwrap();
    let description = outcome(&mut filled.vm).unwrap();
    assert_eq!(description.disks[0].contents, DiskContents::Changes);
    assert_eq!(restored_content(&next, &[&saved]), "during_");
}

#[test]
#[ignore = "needs a lab host"]
fn a_cancelled_copy_loses_no_changes() {
    let mut filled = Filled::new("cancelled-copy");
    let first = filled.begin("cancelled-copy-first", None);
    let id = outcome(&mut filled.vm).unwrap().id;

    change(&filled.socket, "changed");
    filled.fill(FILL_MIB);
    drop(filled.begin("cancelled-copy-second", Some(id)));
    ask(&filled.socket, "echo during >/dev/shm/during");
    filled.vm.cancel_snapshot();
    assert_eq!(filled.vm.state(), VmState::Running);
    assert!(filled.vm.take_snapshot_outcome().is_none());

    let third = Directory::on_storage("cancelled-copy-third");
    filled.vm.save(third.files_with_disk(Some(id))).unwrap();
    let description = outcome(&mut filled.vm).unwrap();
    assert_eq!(description.disks[0].contents, DiskContents::Changes);
    assert_eq!(restored_content(&third, &[&first]), "changed");
}

#[test]
#[ignore = "needs a lab host"]
fn a_stop_of_the_guest_does_not_cancel_the_copy() {
    let mut filled = Filled::new("ending-copy");
    for command in ["reboot", "poweroff"] {
        let reboots = filled.vm.reboot_count();
        let saved = filled.end_during_copy(command);
        let refused = filled.vm.act(Action::Resume).unwrap_err();
        assert!(matches!(refused, ActionError::SnapshotInProgress));

        outcome(&mut filled.vm).unwrap();
        if command == "reboot" {
            assert_eq!(filled.vm.state(), VmState::Running);
            assert!(filled.vm.reboot_count() > reboots);
        } else {
            assert_eq!(filled.vm.state(), VmState::Stopped);
            let reason = filled.vm.stop_cause().unwrap().reason;
            assert_eq!(reason, StopReason::PoweredOff);
        }
        assert_eq!(restored_content(&saved, &[]), "before_");
        if command == "reboot" {
            // The next snapshot must take as long as this one.
            filled.fill(FILL_MIB);
        }
    }
}

#[test]
#[ignore = "needs a lab host"]
fn a_vm_can_be_killed_during_the_copy() {
    let mut filled = Filled::new("killed-copy");
    let _saved = filled.begin("killed-copy-snapshot", None);
    filled.vm.kill();
    assert_eq!(filled.vm.state(), VmState::Stopped);
    let error = outcome(&mut filled.vm).unwrap_err();
    assert_eq!(error.code(), ErrorCode::SnapshotInterrupted);
}
