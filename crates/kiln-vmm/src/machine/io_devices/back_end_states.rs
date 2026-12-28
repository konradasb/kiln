//! The state of the back ends of vhost-user devices in a snapshot.
//!
//! The queues of a disk, a network card or an entropy source contain its whole state. A back end of
//! any other type has state of its own, such as the open files of a file system, which only the
//! back end can save and load.

use std::iter;
use std::time::{Duration, Instant};

use kiln_spec::{VhostUserSpec, VmSpec};
use kiln_units::{ByteSize, HexBytes};
use kiln_vhost_user::VhostUser;

use super::{IoDevices, error_of_back_end};
use crate::machine::MachineError;

/// The maximum size of the states of all back ends of a VM together. The state of a VM is limited
/// to 256 MiB, of which shared directories can use half, and each byte takes two digits.
const MAX_SIZE: ByteSize = ByteSize::from_mib(32);

/// The time limit for all back ends together. The VM is paused meanwhile, and the thread that waits
/// also serves its clients.
const TIME_LIMIT: Duration = Duration::from_secs(10);

impl IoDevices {
    /// Returns the first vhost-user device in the spec whose back end has state of its own that it
    /// cannot save.
    pub(crate) fn device_without_saved_state<'spec>(
        &self,
        spec: &'spec VmSpec,
    ) -> Option<&'spec VhostUserSpec> {
        let mut devices = self.with_specs(spec);
        let found = devices.find(|(spec, device)| {
            !spec.kind.is_stateless() && device.check_state_transfer().is_err()
        });
        found.map(|(spec, _)| spec)
    }

    /// Returns the state of each back end that has any, in the order of the spec. The devices must
    /// be at rest. The list is empty if no back end has state.
    ///
    /// # Errors
    ///
    /// Fails if a back end cannot save its state or does not do so in time, or if the states are
    /// too large. The devices can continue.
    pub(in crate::machine) fn save_back_ends(
        &self,
        spec: &VmSpec,
    ) -> Result<Vec<Option<HexBytes>>, MachineError> {
        let deadline = deadline();
        let mut size_left = MAX_SIZE;
        let states = self.with_specs(spec).map(|(spec, device)| {
            if spec.kind.is_stateless() {
                return Ok(None);
            }
            let state = device.save_state(size_left, deadline);
            let state = state.map_err(|source| error_of_back_end(device, source))?;
            let size = ByteSize::from_usize(state.len());
            size_left = size_left.checked_sub(size).unwrap_or(ByteSize::ZERO);
            Ok(Some(HexBytes::from(&*state)))
        });
        let states: Vec<_> = states.collect::<Result<_, MachineError>>()?;
        if states.iter().all(Option::is_none) {
            return Ok(Vec::new());
        }
        Ok(states)
    }

    /// Passes the states of [`Self::save_back_ends`] to the back ends of devices that have not
    /// started. The states are untrusted.
    ///
    /// # Errors
    ///
    /// Fails if a state is missing or unnecessary, or if a back end cannot load its state or does
    /// not do so in time.
    pub(in crate::machine) fn load_back_ends(
        &self,
        spec: &VmSpec,
        states: &[Option<HexBytes>],
    ) -> Result<(), MachineError> {
        let wrong_state = MachineError::WrongState {
            problem: "the states of the vhost-user back ends do not match the spec",
        };
        if states.len() > self.back_ends.len() {
            return Err(wrong_state);
        }
        let deadline = deadline();
        let states = states.iter().map(Option::as_ref).chain(iter::repeat(None));
        for ((spec, device), state) in self.with_specs(spec).zip(states) {
            match state {
                None if spec.kind.is_stateless() => {}
                Some(state) if !spec.kind.is_stateless() => {
                    let loaded = device.load_state(state.as_bytes(), deadline);
                    loaded.map_err(|source| error_of_back_end(device, source))?;
                }
                None | Some(_) => return Err(wrong_state),
            }
        }
        Ok(())
    }

    /// Returns each vhost-user device with its description.
    fn with_specs<'spec, 'device>(
        &'device self,
        spec: &'spec VmSpec,
    ) -> impl Iterator<Item = (&'spec VhostUserSpec, &'device VhostUser)> {
        let devices = self.back_ends.iter().map(AsRef::as_ref);
        spec.vhost_user.iter().zip(devices)
    }
}

/// Returns the end of [`TIME_LIMIT`] from now on.
fn deadline() -> Instant {
    let now = Instant::now();
    now.checked_add(TIME_LIMIT).unwrap_or(now)
}
