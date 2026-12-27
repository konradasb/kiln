//! The arrival of a VM from another process, and the departure of one.
//!
//! This thread serves no clients during an arrival. The process has no VM until then, so it has no
//! other work.

use std::io::Write;
use std::mem;
use std::os::fd::OwnedFd;

use kiln_api::{EventLog, Problem, ReceiveVm, UpgradedConnection, VmOrigin};
use kiln_error_codes::ErrorCode;
use kiln_spec::OnStop;
use kiln_vmm::{ArrivedVm, ArrivingVm, Groundwork, MigrationTarget, Provisions, Vm};

use super::creation::terminal;
use super::reserved_directory::{fit_overrides, record};
use super::{OneVm, OwnPaths};
use crate::control_thread::confine_control_thread;
use crate::failure::{Failure, host_failure};
use crate::runtime_directory::Claim;

/// Returns the target of a migration.
pub(super) fn migration_target(
    target: kiln_api::MigrationTarget,
) -> Result<MigrationTarget, Box<Problem>> {
    let target = MigrationTarget::new(target.connection, target.max_pause);
    target.map_err(|error| {
        Box::new(Problem {
            pointer: Some("/connection/fd".to_owned()),
            ..Problem::new(
                ErrorCode::InvalidValue,
                format!("cannot use the connection: {error}"),
            )
        })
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
            groundwork,
            reserved,
        } = self
        else {
            let detail = "this process already has another VM, and supports only one";
            return Err(Box::new(Problem::new(ErrorCode::VmExists, detail)));
        };
        let arrived = match arrive(
            request,
            reserved.as_ref(),
            groundwork.take().map(|boxed| *boxed),
            source,
        ) {
            Ok(arrived) => arrived,
            Err(problem) => {
                // The source has received the reason, and its client reports it.
                log::warn!("no VM has arrived: {}", problem.detail);
                return Ok(());
            }
        };
        let (own_paths, reserved) = (mem::take(own_paths), reserved.take());
        let name = arrived.vm().name().to_owned();
        *self = match take_over(arrived, &own_paths, reserved) {
            Ok(vm) => {
                let requested = VmOrigin::Spec(Box::new(vm.spec().clone()));
                Self::present(vm, requested, None)
            }
            Err(failure) => {
                // This thread may already be confined, so the process cannot have another VM.
                log::warn!("the VM cannot run here: {}", failure.detail);
                let mut events = EventLog::new();
                events.close();
                Self::Deleted { name, events }
            }
        };
        Ok(())
    }
}

/// Accepts the connection, and receives the contents of the VM.
fn arrive(
    request: ReceiveVm,
    reserved: Option<&Claim>,
    groundwork: Option<Groundwork>,
    mut source: UpgradedConnection,
) -> Result<ArrivedVm, Box<Problem>> {
    let lost = |error| host_failure("to answer the source of a migration", &error);
    source.stream.write_all(&source.greeting).map_err(lost)?;
    let mut arriving =
        ArrivingVm::receive(OwnedFd::from(source.stream).into()).map_err(Failure::from)?;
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
    let terminal = match terminal(arriving.spec()) {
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
/// After a failure, the reserved directory is removed.
fn take_over(
    mut arrived: ArrivedVm,
    own_paths: &OwnPaths,
    reserved: Option<Claim>,
) -> Result<Vm, Failure> {
    let prepared = arrived.vm_mut().prepare_to_run().map_err(Failure::from);
    // A confined thread cannot create files.
    let recorded = prepared.and_then(|()| record(reserved.as_ref(), arrived.vm()));
    let confined = recorded.and_then(|()| confine_control_thread(own_paths, arrived.vm().spec()));
    if let Err(failure) = confined {
        arrived.refuse(&failure.code.to_string(), &failure.detail);
        return Err(failure);
    }
    let vm = arrived.go_on()?;
    reserved.map(Claim::keep);
    Ok(vm)
}
