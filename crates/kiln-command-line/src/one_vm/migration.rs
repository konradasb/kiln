//! The arrival of a VM from another process, and the departure of one.
//!
//! This thread serves no clients during an arrival. The process has no VM until then, so it has no
//! other work.

use std::io::Write;
use std::os::fd::OwnedFd;
use std::{fs, mem};

use kiln_api::{EventLog, Problem, ReceiveVm, UpgradedConnection, VmOrigin};
use kiln_error_codes::ErrorCode;
use kiln_spec::OnStop;
use kiln_vmm::{ArrivedVm, ArrivingVm, Groundwork, MigrationTarget, Provisions, Vm};

use super::creation::{duplicate, terminal};
use super::reserved_directory::{fit_overrides, record};
use super::{OneVm, OwnPaths};
use crate::control_thread::confine_control_thread;
use crate::failure::{Failure, host_failure};
use crate::image_vm::VmFiles;
use crate::runtime_directory::{Claim, VmDirectory};

/// Returns the target of a migration.
pub(super) fn migration_target(
    target: kiln_api::MigrationTarget,
) -> Result<MigrationTarget, Box<Problem>> {
    let copied = target.copy_overlays;
    let target = MigrationTarget::new(target.connection, target.max_pause);
    let target = target.map(|target| target.copying_overlays(copied));
    target.map_err(|error| {
        let detail = format!("cannot use the connection: {error}");
        Problem::invalid_value("/connection/fd", detail)
    })
}

impl OneVm {
    /// Receives a VM, if this process has none yet. Returns after the arrival.
    pub(super) fn receive_vm(
        &mut self,
        request: ReceiveVm,
        source: UpgradedConnection,
    ) -> Result<(), Box<Problem>> {
        let Self::Awaited {
            own_paths,
            preparations,
            reserved,
            cancellation,
            ..
        } = self
        else {
            let detail = "this process already has another VM, and supports only one";
            return Err(Box::new(Problem::new(ErrorCode::VmExists, detail)));
        };
        let cancellation = duplicate(cancellation)?;
        let groundwork = preparations.take();
        let arrived = match arrive(request, reserved.as_ref(), groundwork, source, cancellation) {
            Ok(arrived) => arrived,
            Err(problem) => {
                // The source has received the reason, and its client reports it.
                log::warn!("no VM has arrived: {}", problem.detail);
                return Ok(());
            }
        };
        let (own_paths, reserved) = (mem::take(own_paths), reserved.take());
        let name = arrived.vm().name().to_owned();
        *self = match take_over(arrived, own_paths, reserved) {
            Ok(vm) => {
                let requested = VmOrigin::Spec(Box::new(vm.spec().clone()));
                Self::present(vm, requested, None)
            }
            Err(failure) => {
                // This thread may already be confined, so the process cannot have another VM.
                log::warn!("the VM cannot run here: {}", failure.detail);
                let mut events = EventLog::new();
                events.close();
                Self::Deleted {
                    name,
                    events,
                    end: Ok(None),
                }
            }
        };
        Ok(())
    }
}

/// Accepts the connection, and receives the contents of the VM. The wait for the source ends once
/// `cancellation` is readable.
fn arrive(
    request: ReceiveVm,
    reserved: Option<&Claim>,
    groundwork: Option<Groundwork>,
    mut source: UpgradedConnection,
    cancellation: OwnedFd,
) -> Result<ArrivedVm, Box<Problem>> {
    let lost = |error| host_failure("to answer the source of a migration", &error);
    source.stream.write_all(&source.greeting).map_err(lost)?;
    let connection = OwnedFd::from(source.stream).into();
    let arriving = ArrivingVm::receive_unless_cancelled(connection, Some(cancellation));
    let mut arriving = arriving.map_err(Failure::from)?;
    let mut overrides = request.overrides;
    if let Err(failure) = fit_overrides(reserved, arriving.spec(), &mut overrides) {
        arriving.refuse(&failure.code.to_string(), &failure.detail);
        return Err(failure.into());
    }
    // The saved value applied to the process on the source, like that of a snapshot.
    overrides.lifecycle.on_stop.get_or_insert(OnStop::Stay);
    if let Err(error) = arriving.override_spec(overrides) {
        let problem = Problem::of_spec(&error, "/overrides");
        arriving.refuse(&problem.code, &problem.detail);
        return Err(Box::new(problem));
    }
    let checked = VmFiles::check_arrived(arriving.spec());
    let terminal = match checked.and_then(|()| terminal(arriving.spec())) {
        Ok(terminal) => terminal,
        Err(failure) => {
            arriving.refuse(&failure.code.to_string(), &failure.detail);
            return Err(failure.into());
        }
    };
    let provisions = Provisions {
        terminal,
        groundwork,
        ..Provisions::default()
    };
    Ok(arriving.take(provisions).map_err(Failure::from)?)
}

/// Prepares the VM to run, records it, confines this thread, and takes the VM over from the source.
/// After a failure, the VM continues on the source, and must not start here after a restart of the
/// host. Its records are therefore removed before the source learns of the failure, and the
/// reserved directory afterwards.
fn take_over(
    mut arrived: ArrivedVm,
    mut own_paths: OwnPaths,
    reserved: Option<Claim>,
) -> Result<Vm, Failure> {
    let prepared = arrived.vm_mut().prepare_to_run().map_err(Failure::from);
    // A confined thread cannot create files.
    let recorded = prepared.and_then(|()| {
        record(
            reserved.as_ref(),
            arrived.vm(),
            VmDirectory::write_arrived_vm,
        )
    });
    let own_files = own_paths.files.len();
    let confined = recorded.and_then(|record| {
        own_paths.files.extend(record);
        confine_control_thread(&own_paths, arrived.vm())
    });
    let (arrived, failure) = match confined {
        Ok(()) => match arrived.go_on() {
            Ok(vm) => {
                reserved.map(Claim::keep);
                return Ok(vm);
            }
            Err((arrived, error)) => (*arrived, Failure::from(error)),
        },
        Err(failure) => (arrived, failure),
    };
    for record in own_paths.files.iter().skip(own_files) {
        if let Err(error) = fs::remove_file(record) {
            log::warn!("cannot remove {}: {error}", record.display());
        }
    }
    if let Some(claim) = &reserved
        && let Err(failure) = claim.directory().unlist(claim.lock())
    {
        log::warn!("{}", failure.detail);
    }
    arrived.refuse(&failure.code.to_string(), &failure.detail);
    Err(failure)
}
