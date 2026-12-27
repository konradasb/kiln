//! The egress rules of a guest, which can change while the VM is running.

use kiln_error_codes::ErrorCode;
use kiln_spec::{Destination, SpecError};
use thiserror::Error;

use super::Vm;

/// The reason why the egress rules cannot be changed.
#[derive(Debug, Error)]
pub enum ReachError {
    /// The network card does not exist.
    #[error("the VM has no network card `{id}`; its network cards: {known}")]
    NoNetwork {
        /// The requested ID.
        id: String,
        /// The existing IDs.
        known: String,
    },
    /// The machine no longer exists, and neither do its network cards.
    #[error("the VM has stopped, and its machine no longer exists")]
    MachineGone,
    /// The rules are not valid for this network card.
    #[error(transparent)]
    Invalid(#[from] SpecError),
}

impl ReachError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NoNetwork { .. } => ErrorCode::InvalidValue,
            Self::MachineGone => ErrorCode::StateNotAllowed,
            Self::Invalid(error) => error.code(),
        }
    }
}

impl Vm {
    /// Replaces the egress rules of a network that Kiln manages. The new rules apply to all packets
    /// that the guest sends after this method returns, including those of existing connections.
    ///
    /// # Errors
    ///
    /// Fails without any change if the network card does not exist, or if Kiln does not manage its
    /// network.
    pub fn allow_only(&mut self, id: &str, reach: Vec<Destination>) -> Result<(), ReachError> {
        let cards = self.spec.networks.iter();
        let ids = cards.map(|card| card.id.as_deref().unwrap_or_default());
        let position = ids.clone().position(|known| known == id);
        let position = position.ok_or_else(|| ReachError::NoNetwork {
            id: id.to_owned(),
            known: super::list_of_ids(ids),
        })?;
        let mut spec = self.spec.clone();
        if let Some(card) = spec.networks.get_mut(position) {
            card.reach = Some(reach.clone());
        }
        spec.validate()?;
        let parts = self.parts().ok_or(ReachError::MachineGone)?;
        let card = parts.io_devices().networks.get(position);
        // A network without rules has no filter, and does not need one.
        if let Some(filter) = card.and_then(|card| card.filter()) {
            filter.allow_only(reach);
        }
        self.set_spec(spec);
        Ok(())
    }
}
