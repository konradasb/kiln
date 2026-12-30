//! The time stamp counter (TSC) of a vCPU, and its deadline timer.
//!
//! The TSC of a vCPU is the TSC of the host plus an offset. Saving and restoring the counter value
//! would lose the time between the read and the write, which differs per vCPU. The offset is
//! constant. Synchronised vCPUs therefore remain synchronised in another VM. KVM requires this so
//! that a guest can read its clock without an exit. See decision 0055.

use std::arch::x86_64::__cpuid;
use std::ptr;

use kiln_hypervisor::{ClockReading, HypervisorError, ModelRegister, VcpuClock};
use kvm_bindings::{KVM_VCPU_TSC_CTRL, KVM_VCPU_TSC_OFFSET, kvm_device_attr};
use kvm_ioctls::VcpuFd;
use libc::c_ulong;
use vmm_sys_util::errno;
use vmm_sys_util::ioctl::ioctl_with_ref;

use super::super::refused;
use super::{TIMER_DEADLINE, model_registers, set_model_registers};

/// The request `KVM_SET_DEVICE_ATTR`.
const SET_ATTRIBUTE: c_ulong = 0x4018_aee1;

/// The request `KVM_GET_DEVICE_ATTR`.
const GET_ATTRIBUTE: c_ulong = 0x4018_aee2;

/// The scaling of a TSC whose frequency differs from the host. All calculations round like KVM.
/// The guest would otherwise see a jump of its TSC, because the counter of the host is large.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct CounterScale {
    /// The TSC frequency of the guest.
    pub(crate) guest_khz: u32,
    /// The TSC frequency of the host.
    pub(crate) host_khz: u32,
    /// The precision of the ratio in the processor.
    pub(crate) precision: RatioPrecision,
}

/// The number of fraction bits in the ratio of a scaled TSC.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RatioPrecision {
    /// 32 bits, with the virtualization extension of AMD (SVM).
    Svm,
    /// 48 bits, with that of Intel (VMX).
    Vmx,
}

impl RatioPrecision {
    /// Returns the precision of this processor.
    pub(crate) fn of_host() -> Self {
        const EXTENDED_FEATURES: u32 = 0x8000_0001;
        const SVM: u32 = 1 << 2;
        // Processors without this leaf have no SVM. Intel reserves the bit, which is 0.
        if __cpuid(EXTENDED_FEATURES).ecx & SVM == 0 {
            Self::Vmx
        } else {
            Self::Svm
        }
    }

    /// Returns the number of bits.
    const fn bits(self) -> u32 {
        match self {
            Self::Svm => 32,
            Self::Vmx => 48,
        }
    }
}

impl CounterScale {
    /// Returns whether the difference is too small to require scaling. The measured frequencies of
    /// two identical hosts always differ slightly. KVM has the same limits by default.
    pub(crate) fn is_negligible(self) -> bool {
        const MILLION: u64 = 1_000_000;
        const TOLERANCE: u64 = 250;
        let limit = |parts| u64::from(self.host_khz).saturating_mul(parts) / MILLION;
        let limits = limit(MILLION - TOLERANCE)..=limit(MILLION + TOLERANCE);
        limits.contains(&self.guest_khz.into())
    }

    /// Scales a TSC value of the host to the frequency of the guest, without the offset.
    fn apply(self, host_counter: u64) -> u64 {
        let bits = self.precision.bits();
        let dividend = u128::from(self.guest_khz) << bits;
        let ratio = dividend.checked_div(self.host_khz.into());
        // KVM limits the ratio to 64 bits, and reports a frequency of the host that is not 0.
        let ratio = ratio.and_then(|ratio| u64::try_from(ratio).ok());
        let product = u128::from(host_counter).saturating_mul(ratio.unwrap_or(0).into());
        // The TSC wraps around after its maximum value.
        u64::try_from((product >> bits) & u128::from(u64::MAX)).unwrap_or(0)
    }
}

/// Returns the clock of a vCPU at the instant `at`.
pub(crate) fn read(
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
pub(crate) fn write(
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
                precision: RatioPrecision::Vmx,
            };
            scale.is_negligible()
        };
        assert!(is_negligible(2_000_000, 2_000_000));
        assert!(is_negligible(2_000_500, 2_000_000));
        assert!(!is_negligible(2_000_501, 2_000_000));
        assert!(!is_negligible(1_999_499, 2_000_000));
        assert!(!is_negligible(0, 2_000_000));
        // KVM rounds both limits down, here from 1,999,500.75 and 2,000,501.25.
        assert!(is_negligible(1_999_500, 2_000_001));
        assert!(!is_negligible(1_999_499, 2_000_001));
        assert!(!is_negligible(2_000_502, 2_000_001));
    }

    #[test]
    fn the_counter_is_scaled_to_the_guest_frequency() {
        let scale = CounterScale {
            guest_khz: 3_000_000,
            host_khz: 2_000_000,
            precision: RatioPrecision::Vmx,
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

    #[test]
    fn the_scale_has_the_precision_of_the_processor() {
        // The counter value after 100 days at 3 GHz.
        let host_counter = 100 * 24 * 3600 * 3_000_000_000;
        let scaled = |precision| {
            let scale = CounterScale {
                guest_khz: 2_000_000,
                host_khz: 3_000_000,
                precision,
            };
            scale.apply(host_counter)
        };
        // The ratio is 2/3, which has no finite binary fraction. The errors are 2 ms and 31 ns.
        let exact = host_counter / 3 * 2;
        assert_eq!(exact - scaled(RatioPrecision::Svm), 4_023_314);
        assert_eq!(exact - scaled(RatioPrecision::Vmx), 62);
    }
}
