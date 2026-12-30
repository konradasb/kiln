//! The start of a child that another process creates. The plan arrives there as a message.

use std::borrow::Cow;
use std::io;
use std::os::fd::OwnedFd;

use kiln_vmm::{ChildMain, MachineError, Vm, set_main_of_children};

use super::{ChildPlan, FAILED};
use crate::diagnostics::report;
use crate::failure::host_failure;

/// Sets the main function of all children. This must happen before the creation of a VM.
pub(crate) fn prepare_children() {
    set_main_of_children(main);
}

/// Returns the message with a plan.
///
/// # Errors
///
/// Fails if the plan cannot be encoded.
#[expect(
    clippy::needless_pass_by_value,
    reason = "on Linux, the main function keeps the plan"
)]
pub(super) fn main_for(plan: ChildPlan<'_>) -> io::Result<ChildMain<'_>> {
    Ok(Cow::Owned(serde_json::to_vec(&plan)?))
}

/// The main function of a child. Returns the exit code.
fn main(vm: Result<Vm, MachineError>, files: Vec<OwnedFd>, message: &[u8]) -> u8 {
    match serde_json::from_slice::<ChildPlan<'_>>(message) {
        Ok(plan) => plan.exit_code(vm, files),
        Err(error) => {
            report(&host_failure("to read the plan of a child", &error.into()));
            FAILED
        }
    }
}
