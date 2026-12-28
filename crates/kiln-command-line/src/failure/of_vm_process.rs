//! Conversions from the errors of a process with a VM, or with a service for one.

use kiln_api::{ListenError, Problem};
use kiln_error_codes::ErrorCode;
use kiln_tls_gateway::GatewayError;
use kiln_vmm::{
    ActionError, ForkError, HotplugError, MachineError, MergedLayerError, RestoreError,
    SnapshotError, SnapshotMergeError,
};

use super::Failure;

impl From<&MachineError> for Failure {
    fn from(error: &MachineError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<MachineError> for Failure {
    fn from(error: MachineError) -> Self {
        Self::from(&error)
    }
}

impl From<ActionError> for Failure {
    fn from(error: ActionError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<SnapshotError> for Failure {
    fn from(error: SnapshotError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<SnapshotMergeError> for Failure {
    fn from(error: SnapshotMergeError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<HotplugError> for Failure {
    fn from(error: HotplugError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<MergedLayerError> for Failure {
    fn from(error: MergedLayerError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<ForkError> for Failure {
    fn from(error: ForkError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<RestoreError> for Failure {
    fn from(error: RestoreError) -> Self {
        Self {
            code: error.code(),
            detail: error.to_string(),
            fix: error.fix(),
        }
    }
}

impl From<ListenError> for Failure {
    fn from(error: ListenError) -> Self {
        Self {
            code: ErrorCode::ApiSocketNotMade,
            detail: error.to_string(),
            fix: None,
        }
    }
}

impl From<GatewayError> for Failure {
    fn from(error: GatewayError) -> Self {
        Self {
            code: match error {
                GatewayError::Credentials(_) => ErrorCode::CertificateNotUsable,
                GatewayError::NoVm { .. } => ErrorCode::ProcessNotAnswering,
                GatewayError::NotListening { .. } => ErrorCode::AddressNotUsable,
                _ => ErrorCode::Internal,
            },
            detail: error.to_string(),
            fix: None,
        }
    }
}

impl From<Failure> for Box<Problem> {
    fn from(failure: Failure) -> Self {
        Box::new(Problem::new(failure.code, failure.detail).with_fix(failure.fix))
    }
}
