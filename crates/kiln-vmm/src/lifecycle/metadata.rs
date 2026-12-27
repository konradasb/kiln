//! The metadata of a guest, which can change while the VM is running.

use std::sync::Arc;

use kiln_error_codes::ErrorCode;
use kiln_spec::{Metadata, SpecError};
use serde_json::Value;
use thiserror::Error;

use super::Vm;

/// The reason why the metadata cannot be changed.
#[derive(Debug, Error)]
pub enum MetadataError {
    /// The VM has no metadata service.
    #[error(
        "the VM has no metadata service: its spec did not contain `metadata`, which may be empty"
    )]
    NoService,
    /// The machine no longer exists, and neither do its network cards.
    #[error("the VM has stopped, and its machine no longer exists")]
    MachineGone,
    /// The metadata is invalid.
    #[error(transparent)]
    Invalid(#[from] SpecError),
}

impl MetadataError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NoService => ErrorCode::InvalidValue,
            Self::MachineGone => ErrorCode::StateNotAllowed,
            Self::Invalid(error) => error.code(),
        }
    }
}

impl Vm {
    /// Replaces the metadata of the guest.
    ///
    /// # Errors
    ///
    /// Fails without any change if the VM has no metadata service, or if the metadata is too large.
    pub fn replace_metadata(&mut self, metadata: Metadata) -> Result<(), MetadataError> {
        if self.spec.metadata.is_none() {
            return Err(MetadataError::NoService);
        }
        let mut spec = self.spec.clone();
        spec.metadata = Some(metadata.clone());
        spec.validate()?;
        let parts = self.parts().ok_or(MetadataError::MachineGone)?;
        let metadata = Arc::new(Value::Object(metadata));
        for card in &parts.io_devices().networks {
            card.replace_metadata(&metadata);
        }
        self.set_spec(spec);
        Ok(())
    }
}
