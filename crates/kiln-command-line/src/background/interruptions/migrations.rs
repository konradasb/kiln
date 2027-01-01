//! Tests of migrations whose command is killed.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use kiln_api::{Stop, StopReason, VmState};
use kiln_error_codes::ErrorCode;
use serde_json::json;

use super::{Interrupted, run_command};
use crate::background::kill_points::KillPoint;
use crate::failure::Failure;
use crate::named_vm::NamedVm;

impl Interrupted {
    /// Starts a VM, migrates it, and kills the command at this point.
    fn migrated(point: KillPoint) -> Self {
        let vm = Self::start(|_| json!({}));
        vm.kill(point, "migrations", "the_killed_command")
    }

    /// Returns the failure for a start of the VM.
    fn refused_start(&self) -> Failure {
        let failure = self.vm("web").start().unwrap_err();
        assert_eq!(failure.code, ErrorCode::StateNotAllowed, "{failure:?}");
        failure
    }

    /// Returns the path of the file about the migration.
    fn marker(&self) -> PathBuf {
        self.files.join("images/vms/web/vm.json.migration")
    }
}

#[test]
#[ignore = "is the command of the other tests"]
fn the_killed_command() {
    run_command(|vm, _| {
        // The simulated VM does not migrate itself.
        let migrated = vm.migrate_with("other", || vm.vm());
        migrated.unwrap();
    });
}

#[test]
fn a_guest_that_may_run_elsewhere_does_not_start() {
    for point in [KillPoint::MigrationBegun, KillPoint::Migrated] {
        let interrupted = Interrupted::migrated(point);
        interrupted.restart();
        for _ in 0..2 {
            let failure = interrupted.refused_start();
            assert!(failure.detail.contains("to `other`"), "{failure:?}");
            let fix = failure.fix.unwrap();
            let marker = interrupted.marker();
            assert!(fix.contains(marker.to_str().unwrap()), "{fix}");
        }
        fs::remove_file(interrupted.marker()).unwrap();
        let web = interrupted.vm("web");
        web.directory()
            .check_migration_finished(&web.vm().unwrap())
            .unwrap();
    }
}

#[test]
fn another_command_that_reads_the_file_is_no_migration() {
    let interrupted = Interrupted::migrated(KillPoint::MigrationBegun);
    interrupted.processes.end();
    let reader = fs::File::open(interrupted.marker()).unwrap();
    reader.try_lock_shared().unwrap();
    let failure = interrupted.refused_start();
    assert!(failure.detail.contains("was interrupted"), "{failure:?}");
}

#[test]
fn the_process_of_the_vm_knows_the_outcome() {
    let interrupted = Interrupted::migrated(KillPoint::Migrated);
    interrupted.processes.change(|vm| {
        vm.state = VmState::Stopped;
        vm.stop = Some(Stop {
            reason: StopReason::Migrated,
            problem: None,
            exit_code: None,
        });
    });
    drop(interrupted.vm("web").begin_change().unwrap());
    assert!(!interrupted.marker().exists());
    interrupted.restart();
    let failure = interrupted.refused_start();
    assert!(failure.detail.contains("has migrated"), "{failure:?}");

    // The guest continues here after the end of the command.
    let interrupted = Interrupted::migrated(KillPoint::MigrationBegun);
    drop(interrupted.vm("web").begin_change().unwrap());
    assert!(!interrupted.marker().exists());
}

/// The process of the VM can end during the handover, while the command waits for the destination.
#[test]
fn a_vm_does_not_start_during_its_migration() {
    let interrupted = Interrupted::start(|_| json!({}));
    let migrate = || {
        interrupted.processes.end();
        let failure = interrupted.refused_start();
        assert!(failure.detail.contains("is in progress"), "{failure:?}");
        Err(Failure {
            code: ErrorCode::MigrationOutcomeUnknown,
            detail: String::new(),
            fix: None,
        })
    };
    let migrated = interrupted.vm("web").migrate_with("other", migrate);
    migrated.unwrap_err();
    let failure = interrupted.refused_start();
    assert!(failure.detail.contains("was interrupted"), "{failure:?}");
}

#[test]
fn a_resumed_guest_belongs_to_this_host() {
    let interrupted = Interrupted::migrated(KillPoint::MigrationBegun);
    interrupted
        .processes
        .change(|vm| vm.state = VmState::Paused);
    // The guest may run at the destination.
    drop(interrupted.vm("web").begin_change().unwrap());
    assert!(interrupted.marker().exists());
    let fix = interrupted.refused_start().fix.unwrap();
    assert!(fix.starts_with("check the destination"), "{fix}");
    assert!(fix.ends_with("`kiln resume web`"), "{fix}");
    let named = NamedVm::Background(interrupted.vm("web"));
    let failure = named.agent(Duration::ZERO).unwrap_err();
    assert_eq!(failure.fix, Some(fix));
    interrupted.vm("web").resume().unwrap();
    assert!(!interrupted.marker().exists());
}

#[test]
fn a_failed_migration_is_recorded_if_its_outcome_is_known() {
    let interrupted = Interrupted::start(|_| json!({}));
    let vm = interrupted.vm("web");
    let fail = |code| {
        let failure = || Failure {
            code,
            detail: String::new(),
            fix: None,
        };
        let migrate = || {
            // Another command meanwhile does not take the file for that of a killed command.
            drop(vm.begin_change().unwrap());
            assert!(interrupted.marker().exists());
            // A second migration does not remove it either.
            vm.migrate_with("third", || Err(failure())).unwrap_err();
            assert!(interrupted.marker().exists());
            Err(failure())
        };
        vm.migrate_with("other", migrate).unwrap_err();
        interrupted.marker().exists()
    };
    assert!(!fail(ErrorCode::MigrationRefused));
    assert!(fail(ErrorCode::MigrationOutcomeUnknown));
    // The guest runs here.
    drop(vm.begin_change().unwrap());
    assert!(!interrupted.marker().exists());
}

/// The process has ended before the request, so the guest has certainly not moved.
#[test]
fn a_stopped_vm_starts_again_after_a_refused_migration() {
    let interrupted = Interrupted::start(|_| json!({}));
    interrupted.processes.end();
    let vm = interrupted.vm("web");
    let migrated = vm.migrate_with("other", || vm.client().pause().and_then(|()| vm.vm()));
    assert_eq!(migrated.unwrap_err().code, ErrorCode::ProcessGone);
    assert!(!interrupted.marker().exists());
}

#[test]
fn a_refused_migration_does_not_hide_an_interrupted_one() {
    let interrupted = Interrupted::migrated(KillPoint::MigrationBegun);
    interrupted.processes.end();
    let vm = interrupted.vm("web");
    for _ in 0..2 {
        let migrated = vm.migrate_with("third", || vm.client().pause().and_then(|()| vm.vm()));
        assert_eq!(migrated.unwrap_err().code, ErrorCode::ProcessGone);
        let failure = interrupted.refused_start();
        assert!(failure.detail.contains("to `other`"), "{failure:?}");
    }
}

#[test]
fn a_migrated_vm_is_not_to_be_started_again() {
    let interrupted = Interrupted::start(|_| json!({}));
    interrupted.processes.end();
    let vm = interrupted.vm("web");
    vm.record_migration().unwrap();
    for failure in [
        vm.client().pause().unwrap_err(),
        NamedVm::Background(interrupted.vm("web"))
            .agent(Duration::ZERO)
            .unwrap_err(),
        vm.migrate_with("other", || vm.client().pause().and_then(|()| vm.vm()))
            .unwrap_err(),
    ] {
        assert!(failure.detail.contains("has migrated"), "{failure:?}");
        assert!(failure.fix.unwrap().contains("`kiln rm web`"));
    }
}
