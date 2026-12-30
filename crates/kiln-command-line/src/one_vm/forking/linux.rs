//! The start of a child that is a fork of the VM process.

use std::io;

use kiln_vmm::ChildMain;

use super::ChildPlan;

/// Does nothing, because a child receives its main function with its memory.
pub(crate) fn prepare_children() {}

/// Returns the main function for a plan.
///
/// # Errors
///
/// Never.
#[expect(clippy::unnecessary_wraps, reason = "macOS encodes the plan")]
pub(super) fn main_for(plan: ChildPlan<'_>) -> io::Result<ChildMain<'_>> {
    Ok(Box::new(move |vm, files| plan.exit_code(vm, files)))
}
