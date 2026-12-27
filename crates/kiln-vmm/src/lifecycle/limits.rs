//! The rate limits of a VM's devices, which can change while the VM is running.

use kiln_error_codes::ErrorCode;
use kiln_spec::{RateLimitSpec, SpecError, VmSpec};
use thiserror::Error;

use super::Vm;
use crate::machine::{IoDevices, limit_of_spec};

/// The subject of a rate limit, by its name in the spec.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Limited {
    /// The disk with this ID, without its rate limit group.
    Disk(String),
    /// The receive direction of the network card with this ID.
    Received(String),
    /// The send direction of the network card with this ID.
    Sent(String),
    /// The output of the console.
    Console,
    /// All devices whose `rate_limit_group` has this name.
    Group(String),
}

/// The reason why a rate limit cannot be changed.
#[derive(Debug, Error)]
pub enum LimitError {
    /// The device or the group does not exist.
    #[error("the VM has no {kind} `{name}`; existing: {known}")]
    Unknown {
        /// The kind of the device.
        kind: &'static str,
        /// The requested name.
        name: String,
        /// The existing names.
        known: String,
    },
    /// The machine no longer exists, and neither do its devices.
    #[error("the VM has stopped, and its machine no longer exists")]
    MachineGone,
    /// The rate limit is invalid.
    #[error(transparent)]
    Invalid(#[from] SpecError),
}

impl LimitError {
    /// Returns the error code.
    #[must_use]
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Unknown { .. } => ErrorCode::InvalidValue,
            Self::MachineGone => ErrorCode::StateNotAllowed,
            Self::Invalid(error) => error.code(),
        }
    }
}

impl Vm {
    /// Replaces a rate limit. The new limit starts with a full token bucket, and delayed requests
    /// are reconsidered immediately. A limit without any field removes the limit.
    ///
    /// # Errors
    ///
    /// Fails without any change if the subject does not exist, if the limit is invalid, or if the
    /// device supports no limit.
    pub fn change_limit(&mut self, what: &Limited, limit: RateLimitSpec) -> Result<(), LimitError> {
        limit.check()?;
        let mut spec = self.spec.clone();
        let position = note_limit(&mut spec, what, limit)?;
        spec.validate()?;
        let parts = self.parts().ok_or(LimitError::MachineGone)?;
        let (devices, limit) = (parts.io_devices(), limit_of_spec(&limit));
        let limiter = match what {
            Limited::Disk(_) => devices.disks.get(position).map(|disk| disk.limits().own()),
            Limited::Received(_) => {
                let card = devices.networks.get(position);
                card.map(|card| card.limits().receive.own())
            }
            Limited::Sent(_) => {
                let card = devices.networks.get(position);
                card.map(|card| card.limits().send.own())
            }
            Limited::Group(name) => devices.limiters.named(name),
            Limited::Console => {
                parts.change_console_limit(limit);
                None
            }
        };
        if let Some(limiter) = limiter {
            limiter.change(limit);
            apply_limits(devices);
        }
        self.set_spec(spec);
        Ok(())
    }
}

/// Changes a rate limit in a spec, and returns the position of the device.
fn note_limit(
    spec: &mut VmSpec,
    what: &Limited,
    limit: RateLimitSpec,
) -> Result<usize, LimitError> {
    let own = (limit != RateLimitSpec::default()).then_some(limit);
    Ok(match what {
        Limited::Disk(id) => {
            let ids = spec.disks.iter().map(|disk| disk.id.as_deref());
            let position = find("disk", id, ids.map(Option::unwrap_or_default))?;
            spec.disks[position].rate_limit = own;
            position
        }
        Limited::Received(id) | Limited::Sent(id) => {
            let ids = spec.networks.iter().map(|card| card.id.as_deref());
            let position = find("network card", id, ids.map(Option::unwrap_or_default))?;
            let card = &mut spec.networks[position];
            if matches!(what, Limited::Sent(_)) {
                card.send_rate_limit = own;
            } else {
                card.receive_rate_limit = own;
            }
            position
        }
        Limited::Console => {
            spec.serial.rate_limit = own;
            0
        }
        Limited::Group(name) => {
            let names = spec.rate_limits.keys().map(String::as_str);
            let position = find("rate limit", name, names)?;
            // The group stays in the spec without a limit, because devices refer to it.
            spec.rate_limits.insert(name.clone(), limit);
            position
        }
    })
}

/// Returns the position of a name.
fn find<'name>(
    kind: &'static str,
    name: &str,
    known: impl Iterator<Item = &'name str> + Clone,
) -> Result<usize, LimitError> {
    let position = known.clone().position(|known| known == name);
    position.ok_or_else(|| LimitError::Unknown {
        kind,
        name: name.to_owned(),
        known: super::list_of_ids(known),
    })
}

/// Applies new limits to all devices, because any of them may belong to the changed group.
fn apply_limits(devices: &IoDevices) {
    for disk in &devices.disks {
        disk.apply_limits();
    }
    for card in &devices.networks {
        card.apply_limits();
    }
}
