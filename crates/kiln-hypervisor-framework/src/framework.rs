//! The interface of Hypervisor.framework.
//!
//! This module contains all calls of the framework. Its functions are safe, except the one that
//! gives memory to the guest.
#![expect(unsafe_code, reason = "the framework has a C interface")]

mod configuration;
mod functions;
mod thread_vcpu;
mod virtual_machine;

use std::io::{self, ErrorKind};

use kiln_hypervisor::HypervisorError;
use thiserror::Error;

pub(crate) use configuration::{feature_register, max_address_bits, max_vcpus};
pub(crate) use thread_vcpu::{Exit, ThreadVcpu, VcpuHandle, VectorRegister};
pub(crate) use virtual_machine::{GuestAccess, VirtualMachine};

/// The name of the interface in error messages.
const NAME: &str = "Hypervisor.framework";

/// The error code of the framework for a program without the entitlement.
const DENIED: u32 = 0xfae9_4007;

/// An error code of the framework (`hv_return_t`).
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{} (error {:#x} of {NAME})", self.meaning(), self.0)]
struct FrameworkError(i32);

impl FrameworkError {
    /// Returns the meaning of the code.
    fn meaning(self) -> &'static str {
        match self.0.cast_unsigned() {
            0xfae9_4002 => "the resource is in use",
            0xfae9_4003 => "an argument is invalid",
            0xfae9_4004 => "the state of the guest is invalid",
            0xfae9_4005 => "a resource is exhausted",
            0xfae9_4006 => "no VM exists",
            DENIED => {
                "the program is not signed with the entitlement com.apple.security.hypervisor"
            }
            0xfae9_4008 => "the resource exists already",
            0xfae9_400f => "this Mac does not support the operation",
            _ => "the operation failed",
        }
    }
}

/// Converts the result of a function to an error that names the action.
fn check(action: &'static str, result: i32) -> Result<(), HypervisorError> {
    if result == 0 {
        return Ok(());
    }
    if result.cast_unsigned() == DENIED {
        return Err(HypervisorError::Open {
            interface: NAME,
            source: io::Error::new(ErrorKind::PermissionDenied, FrameworkError(result)),
        });
    }
    Err(refused(action, FrameworkError(result)))
}

/// Returns the error for a rejected action.
pub(crate) fn refused(
    action: &'static str,
    cause: impl Into<Box<dyn std::error::Error + Send + Sync>>,
) -> HypervisorError {
    HypervisorError::Refused {
        action,
        source: io::Error::other(cause),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_entitlement_is_named() {
        let error = check("create a VM", DENIED.cast_signed()).unwrap_err();
        assert_eq!(
            error.to_string(),
            "cannot open Hypervisor.framework: the program is not signed with the entitlement \
             com.apple.security.hypervisor (error 0xfae94007 of Hypervisor.framework)"
        );
    }
}
