//! The time stamp counter (TSC) of a vCPU, and its deadline timer.
//!
//! The TSC of a vCPU is the TSC of the host plus an offset. Saving and restoring the counter value
//! would lose the time between the read and the write, which differs per vCPU. The offset is
//! constant. Synchronised vCPUs therefore remain synchronised in another VM. KVM requires this so
//! that a guest can read its clock without an exit. See decision 0055.

use std::ptr;

use kvm_bindings::{KVM_VCPU_TSC_CTRL, KVM_VCPU_TSC_OFFSET, kvm_device_attr};
use kvm_ioctls::VcpuFd;
use libc::c_ulong;
use vmm_sys_util::errno;
use vmm_sys_util::ioctl::ioctl_with_ref;

use super::super::refused;
use super::{TIMER_DEADLINE, model_registers, set_model_registers};
use crate::{ClockReading, HypervisorError, ModelRegister, VcpuClock};

/// The request `KVM_SET_DEVICE_ATTR`.
const SET_ATTRIBUTE: c_ulong = 0x4018_aee1;

/// The request `KVM_GET_DEVICE_ATTR`.
const GET_ATTRIBUTE: c_ulong = 0x4018_aee2;

/// The scaling of a TSC whose frequency differs from the host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::kvm) struct CounterScale {
    /// The TSC frequency of the guest.
    pub(in crate::kvm) guest_khz: u32,
    /// The TSC frequency of the host.
    pub(in crate::kvm) host_khz: u32,
}

impl CounterScale {
    /// Returns whether the difference is too small to require scaling. The measured frequencies of
    /// two identical hosts always differ slightly. KVM uses the same threshold.
    pub(in crate::kvm) fn is_negligible(self) -> bool {
        const PARTS_PER_MILLION: u64 = 250;
        let difference = u64::from(self.guest_khz.abs_diff(self.host_khz));
        let allowed = u64::from(self.host_khz).saturating_mul(PARTS_PER_MILLION);
        difference.saturating_mul(1_000_000) <= allowed
    }

    /// Scales a TSC value of the host to the frequency of the guest, without the offset.
    fn apply(self, host_counter: u64) -> u64 {
        let product = u128::from(host_counter).saturating_mul(self.guest_khz.into());
        let scaled = product.checked_div(self.host_khz.into()).unwrap_or(product);
        // The TSC wraps around after its maximum value.
        u64::try_from(scaled & u128::from(u64::MAX)).unwrap_or(0)
    }
}

/// Returns the clock of a vCPU at the instant `at`.
pub(in crate::kvm) fn read(
    vcpu: &VcpuFd,
    scale: Option<CounterScale>,
    at: &ClockReading,
) -> Result<VcpuClock, HypervisorError> {
    let deadline = model_registers(vcpu, &[TIMER_DEADLINE])?;
    let mut offset = 0;
    access_offset(vcpu, GET_ATTRIBUTE, &mut offset)
        .map_err(refused("read the time stamp counter"))?;
    Ok(VcpuClock {
        time_stamp_counter: scaled(at.host_counter, scale).wrapping_add(offset),
        // A missing register would already have caused an error.
        timer_deadline: deadline.first().map_or(0, |register| register.value),
    })
}

/// Sets the clock of a vCPU, so that it had the value `clock` at the instant `at`.
pub(in crate::kvm) fn write(
    vcpu: &VcpuFd,
    scale: Option<CounterScale>,
    clock: &VcpuClock,
    at: &ClockReading,
) -> Result<(), HypervisorError> {
    let mut offset = clock
        .time_stamp_counter
        .wrapping_sub(scaled(at.host_counter, scale));
    access_offset(vcpu, SET_ATTRIBUTE, &mut offset)
        .map_err(refused("set the time stamp counter"))?;
    // KVM compares the deadline with the TSC, so the TSC must be set first.
    let deadline = ModelRegister {
        index: TIMER_DEADLINE,
        value: clock.timer_deadline,
    };
    set_model_registers(vcpu, &[deadline])
}

/// Applies the optional scaling to a TSC value of the host.
fn scaled(host_counter: u64, scale: Option<CounterScale>) -> u64 {
    scale.map_or(host_counter, |scale| scale.apply(host_counter))
}

/// Reads or writes the TSC offset of a vCPU.
#[expect(
    unsafe_code,
    reason = "`kvm-ioctls` does not support vCPU attributes on x86-64"
)]
fn access_offset(
    vcpu: &VcpuFd,
    request: c_ulong,
    offset: &mut u64,
) -> Result<(), kvm_ioctls::Error> {
    let address = ptr::from_mut(offset).expose_provenance();
    let attribute = kvm_device_attr {
        flags: 0,
        group: KVM_VCPU_TSC_CTRL,
        attr: KVM_VCPU_TSC_OFFSET.into(),
        addr: u64::try_from(address).map_err(|_| errno::Error::new(libc::EFAULT))?,
    };
    // SAFETY: both requests require this structure. KVM reads or writes 8 bytes at the address,
    // which is the address of the exclusively borrowed `offset`.
    let result = unsafe { ioctl_with_ref(vcpu, request, &attribute) };
    if result == 0 {
        Ok(())
    } else {
        Err(errno::Error::last())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn differences_up_to_250_parts_per_million_are_negligible() {
        let is_negligible = |guest_khz, host_khz| {
            let scale = CounterScale {
                guest_khz,
                host_khz,
            };
            scale.is_negligible()
        };
        assert!(is_negligible(2_000_000, 2_000_000));
        assert!(is_negligible(2_000_500, 2_000_000));
        assert!(!is_negligible(2_000_501, 2_000_000));
        assert!(!is_negligible(1_999_499, 2_000_000));
        assert!(!is_negligible(0, 2_000_000));
    }

    #[test]
    fn the_counter_is_scaled_to_the_guest_frequency() {
        let scale = CounterScale {
            guest_khz: 3_000_000,
            host_khz: 2_000_000,
        };
        assert_eq!(scale.apply(1000), 1500);
        // The counter value after 50 years at 4 GHz.
        let long = 50 * 365 * 24 * 3600 * 4_000_000_000;
        assert_eq!(scale.apply(long), long / 2 * 3);
        assert_eq!(
            scale.apply(u64::MAX - 1),
            (u64::MAX - 1).wrapping_add(u64::MAX / 2)
        );
    }
}
