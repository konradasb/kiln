//! The VMs that a command may remove, by their state.

use kiln_api::VmState;
use kiln_error_codes::ErrorCode;

use crate::failure::Failure;

/// The VMs that a command may remove.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Removable {
    /// Any VM. A running guest is killed.
    Any,
    /// Only a VM whose guest has stopped or has not been started, so that the command does not kill
    /// a running guest by mistake.
    AtRest,
}

impl Removable {
    /// Fails if these VMs do not include one with this name in this state.
    pub(crate) fn check(self, name: &str, state: VmState) -> Result<(), Failure> {
        if self == Self::Any || matches!(state, VmState::Created | VmState::Stopped) {
            return Ok(());
        }
        Err(Failure {
            code: ErrorCode::StateNotAllowed,
            detail: format!("`{name}` is {state}"),
            fix: Some(format!(
                "stop it first with `kiln stop {name}`, or use `--force`"
            )),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_vm_is_only_removed_on_request() {
        let removable = |removable: Removable, state| removable.check("web", state).is_ok();
        for state in [VmState::Created, VmState::Stopped] {
            assert!(removable(Removable::AtRest, state));
            assert!(removable(Removable::Any, state));
        }
        for state in [VmState::Running, VmState::Paused] {
            assert!(!removable(Removable::AtRest, state));
            assert!(removable(Removable::Any, state));
        }
    }
}
