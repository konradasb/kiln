//! The host resources of a VM that belong to its directory: the console log and the default socket of
//! the vsock device.

use kiln_error_codes::ErrorCode;
use kiln_spec::{OnStop, SerialOutput, SpecOverrides, VmSpec};
use kiln_units::ByteSize;

use crate::failure::Failure;
use crate::runtime_directory::VmDirectory;
use crate::vm_description::complete;

/// The default limit for the console log. The runtime directory is in memory, which no guest may
/// exhaust.
pub(super) const KEPT_OUTPUT: ByteSize = ByteSize::from_mib(4);

/// Completes the spec of a new VM in this directory, and validates it.
pub(crate) fn complete_spec(spec: &mut VmSpec, directory: &VmDirectory) -> Result<(), Failure> {
    complete(spec, Some(directory))?;
    check_that_it_stays(spec.lifecycle.on_stop)?;
    if spec.serial.output == SerialOutput::Terminal {
        spec.serial.keep.get_or_insert(KEPT_OUTPUT);
    }
    Ok(())
}

/// Completes the overrides of a restored or migrated VM that continues in this directory. `saved` is
/// its spec without the overrides.
pub(crate) fn complete_overrides(
    saved: &VmSpec,
    overrides: &mut SpecOverrides,
    directory: &VmDirectory,
) -> Result<(), Failure> {
    check_that_it_stays(overrides.lifecycle.on_stop)?;
    let mut new = saved.clone();
    overrides.apply_to(&mut new)?;
    if new.serial.output == SerialOutput::Terminal && new.serial.keep.is_none() {
        overrides.serial.keep = Some(KEPT_OUTPUT);
    }
    // The default vsock socket was in the directory of the saved VM. A socket at another path was
    // the user's choice, and stays.
    let had_own_socket = |name: &String| {
        let socket = saved.vsock.as_ref().and_then(|vsock| vsock.socket.as_ref());
        socket.is_some_and(|socket| VmDirectory::is_vsock_socket_of(name, socket))
    };
    if saved.name.as_ref().is_some_and(had_own_socket) {
        let vsock = overrides.vsock.get_or_insert_default();
        vsock.socket.get_or_insert_with(|| directory.vsock_socket());
    }
    Ok(())
}

/// Checks that the process of a background VM continues after the VM has stopped. Only the process
/// can report the reason for the stop.
fn check_that_it_stays(on_stop: Option<OnStop>) -> Result<(), Failure> {
    if on_stop != Some(OnStop::Exit) {
        return Ok(());
    }
    Err(Failure {
        code: ErrorCode::InvalidValue,
        detail:
            "`lifecycle.on_stop` cannot be `exit` for a background VM, because the reason for its \
                 stop would be lost"
                .to_owned(),
        fix: Some("remove the field, or run a new VM without `--detach`".to_owned()),
    })
}
