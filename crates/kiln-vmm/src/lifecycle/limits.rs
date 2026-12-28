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
    /// The syncs of the pmem device with this ID.
    Pmem(String),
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
            Limited::Pmem(_) => devices.pmem.get(position).map(|pmem| pmem.limits().own()),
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
        Limited::Pmem(id) => {
            let ids = spec.pmem.iter().map(|device| device.id.as_deref());
            let position = find("pmem device", id, ids.map(Option::unwrap_or_default))?;
            let device = &mut spec.pmem[position];
            device.rate_limit = own;
            device.check_rate_limit()?;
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
    for pmem in &devices.pmem {
        pmem.apply_limits();
    }
    for card in &devices.networks {
        card.apply_limits();
    }
}

#[cfg(test)]
mod tests {
    use kiln_units::ByteSize;
    use serde_json::json;

    use super::*;

    #[test]
    fn a_pmem_device_accepts_only_a_limit_of_its_syncs() {
        let document = json!({
            "boot": { "kernel": "/vmlinux" },
            "pmem": [{ "path": "/a" }, { "path": "/b" }],
        });
        let mut spec = VmSpec::from_value(document).unwrap();
        spec.name_devices();
        let device = Limited::Pmem("pmem1".to_owned());
        let syncs = RateLimitSpec {
            operations: Some(5),
            ..RateLimitSpec::default()
        };
        assert_eq!(note_limit(&mut spec, &device, syncs).unwrap(), 1);
        assert_eq!(spec.pmem[1].rate_limit, Some(syncs));
        let none = RateLimitSpec::default();
        note_limit(&mut spec, &device, none).unwrap();
        assert_eq!(spec.pmem[1].rate_limit, None);

        let bandwidth = RateLimitSpec {
            bandwidth: Some(ByteSize::from_mib(1)),
            ..none
        };
        let Err(LimitError::Invalid(error)) = note_limit(&mut spec, &device, bandwidth) else {
            unreachable!("the device does not see the size of a write");
        };
        assert_eq!(error.pointer(), "/bandwidth");
        let other = Limited::Pmem("pmem2".to_owned());
        let error = note_limit(&mut spec, &other, syncs).unwrap_err();
        assert!(
            error.to_string().contains("existing: `pmem0`, `pmem1`"),
            "{error}"
        );
    }
}
