//! The creation of the VM from a spec or a snapshot.

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::mem;
use std::os::fd::{AsFd, OwnedFd};

use kiln_api::{NewNetwork, Problem, VmOrigin};
use kiln_spec::{OnStop, SerialOutput, VmSpec};
use kiln_units::ByteSize;
use kiln_vmm::{ConsoleFiles, ConsoleOutput, Groundwork, PassedFiles, Provisions, SavedVm, Vm};

use super::passed_networks::passed_networks;
use super::reserved_directory::{fit_overrides, fit_spec, record};
use super::{OneVm, document};
use crate::failure::{Failure, host_failure};
use crate::parent_process::{Dependence, outlive_parent};
use crate::runtime_directory::{Claim, VmDirectory};

/// Returns a console that writes to standard output and has no input, because the process is
/// usually in the background. If standard output is a file, `keep` is the size of the newest output
/// to keep.
fn standard_output(keep: Option<ByteSize>) -> io::Result<ConsoleFiles> {
    let output = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    Ok(ConsoleFiles {
        input: None,
        output: ConsoleOutput::file(output, keep)?,
        end_key: None,
        written: None,
    })
}

/// Returns the console files of a VM whose spec selects the terminal.
pub(super) fn terminal(spec: &VmSpec) -> Result<Option<ConsoleFiles>, Failure> {
    match spec.serial.output {
        SerialOutput::Terminal => {
            let files = standard_output(spec.serial.keep);
            files
                .map(Some)
                .map_err(|error| host_failure("to duplicate a file descriptor", &error))
        }
        SerialOutput::File | SerialOutput::Fifo | SerialOutput::None => Ok(None),
    }
}

/// Duplicates the file that cancels a creation.
pub(super) fn duplicate(cancellation: &OwnedFd) -> Result<OwnedFd, Failure> {
    let duplicate = cancellation.try_clone();
    duplicate.map_err(|error| host_failure("to duplicate a file descriptor", &error))
}

impl OneVm {
    /// Creates the VM of this process and records it, if there is none yet. `files` and `networks`
    /// are those of the request.
    pub(super) fn create_awaited(
        &mut self,
        origin: VmOrigin,
        files: PassedFiles,
        networks: BTreeMap<String, NewNetwork>,
    ) -> Result<(), Box<Problem>> {
        let Self::Awaited {
            own_paths,
            preparations,
            reserved,
            reserved_by_creator,
            dependence,
            cancellation,
        } = self
        else {
            return Ok(());
        };
        let directory = reserved.as_ref();
        let vm = match &origin {
            VmOrigin::Spec(spec) => {
                let mut spec = VmSpec::clone(spec);
                fit_spec(directory, &mut spec)?;
                new_vm(spec, preparations.take(), files, networks)?
            }
            VmOrigin::Snapshot(saved) => {
                let cancellation = duplicate(cancellation)?;
                let groundwork = preparations.take();
                restored_vm(saved, directory, groundwork, files, networks, cancellation)?
            }
        };
        record(directory, &vm, VmDirectory::write_background_vm)?;
        // A kill of the command ends this process until the next step, and the command may not live
        // to record the VM afterwards.
        if let Some(directory) = reserved_by_creator {
            directory.write_background_vm(&document(&vm))?;
        }
        if *dependence == Some(Dependence::UntilCreation) {
            outlive_parent()?;
        }
        reserved.take().map(Claim::keep);
        let unconfined = Some(mem::take(own_paths));
        *self = Self::present(vm, origin, unconfined);
        Ok(())
    }
}

/// Creates a VM. Its devices and vCPUs follow after the response. `networks` contains the networks
/// that the client has created, and refers to `files`.
fn new_vm(
    mut spec: VmSpec,
    groundwork: Option<Groundwork>,
    files: PassedFiles,
    networks: BTreeMap<String, NewNetwork>,
) -> Result<Vm, Box<Problem>> {
    spec.name_devices();
    let networks = passed_networks(networks, &spec, &files)?;
    let on_stop = &mut spec.lifecycle.on_stop;
    on_stop.get_or_insert(OnStop::Stay);
    let terminal = terminal(&spec)?;
    Ok(Vm::plan(
        spec,
        Provisions {
            terminal,
            groundwork,
            files,
            networks,
        },
    )
    .map_err(Failure::from)?)
}

/// Creates a paused VM from a snapshot. `networks` is like that of [`new_vm`]. The wait for the
/// data of a stream ends once `cancellation` is readable.
fn restored_vm(
    request: &kiln_api::SavedVm,
    reserved: Option<&Claim>,
    groundwork: Option<Groundwork>,
    files: PassedFiles,
    networks: BTreeMap<String, NewNetwork>,
    cancellation: OwnedFd,
) -> Result<Vm, Box<Problem>> {
    let mut overrides = request.overrides.clone();
    // The saved value applied to the process of the saved VM. The clients of this process need the
    // VM to stay after its stop, to learn the reason.
    overrides.lifecycle.on_stop.get_or_insert(OnStop::Stay);
    let files = files.replacing(request.files.clone());
    let saved = SavedVm::open_unless_cancelled(&request.path, &files, Some(cancellation));
    let saved = saved.map_err(Failure::from)?;
    let mut saved = saved
        .with_parents(request.parents.clone())
        .with_disk_server(request.disk_server.clone());
    fit_overrides(reserved, saved.spec(), &mut overrides)?;
    let overridden = saved.override_spec(&overrides);
    overridden.map_err(|error| Problem::of_spec(&error, "/snapshot/overrides"))?;
    let networks = passed_networks(networks, saved.spec(), &files)?;
    let terminal = terminal(saved.spec())?;
    Ok(saved
        .restore(
            &request.memory,
            request.clock,
            Provisions {
                terminal,
                groundwork,
                files,
                networks,
            },
        )
        .map_err(Failure::from)?)
}
