//! Conversions from the errors of a process with a VM, or with a service for one.

use kiln_api::{ListenError, Problem};
use kiln_error_codes::ErrorCode;
use kiln_snapshot::FileError;
use kiln_tls_gateway::GatewayError;
use kiln_vmm::{
    ActionError, DebuggerError, ForkError, GuestResourceError, HotplugError, ImageFileError,
    MachineError, MergeError, MergedLayerError, RecordError, RestoreError, SnapshotError,
    SnapshotMergeError,
};

use super::{Failure, fix_of_output};

impl From<&MachineError> for Failure {
    fn from(error: &MachineError) -> Self {
        Self::of(error.code(), error, error.fix())
    }
}

impl From<MachineError> for Failure {
    fn from(error: MachineError) -> Self {
        Self::from(&error)
    }
}

/// Implements the conversion from errors of `kiln-vmm`, which all have a code and possibly a fix.
macro_rules! convert {
    ($($error:ty),+ $(,)?) => {
        $(impl From<$error> for Failure {
            fn from(error: $error) -> Self {
                Self::of(error.code(), &error, error.fix())
            }
        })+
    };
}

convert!(
    ActionError,
    DebuggerError,
    ForkError,
    GuestResourceError,
    HotplugError,
    MergedLayerError,
    RecordError,
    RestoreError,
    SnapshotError,
);

/// Implements the conversion from errors without a fix.
macro_rules! convert_without_fix {
    ($($error:ty),+ $(,)?) => {
        $(impl From<$error> for Failure {
            fn from(error: $error) -> Self {
                Self::of(error.code(), &error, None)
            }
        })+
    };
}

convert_without_fix!(ImageFileError, MergeError);

impl From<SnapshotMergeError> for Failure {
    fn from(error: SnapshotMergeError) -> Self {
        let fix = match &error {
            SnapshotMergeError::NotWritten(FileError { source, .. }) => fix_of_output(source),
            _ => error.fix(),
        };
        Self::of(error.code(), &error, fix)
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
