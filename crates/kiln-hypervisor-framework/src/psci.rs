//! The firmware interface of the guest: the Power State Coordination Interface (PSCI) of Arm,
//! version 1.0, and the version query of the SMC Calling Convention, version 1.1.
//!
//! A guest uses the interface to start and to stop its vCPUs, and to reset or power off the
//! machine. The guest controls the number of the function and all arguments.

use kiln_hypervisor::VcpuStop;

use crate::vcpu_states::{Power, Start, StartError, VcpuStates};

/// The bit in the number of a function whose arguments have 64 bits.
const ARGUMENTS_64_BIT: u32 = 1 << 30;

/// `SMCCC_VERSION`.
const CONVENTION_VERSION: u32 = 0x8000_0000;
/// `SMCCC_ARCH_FEATURES`.
const CONVENTION_FEATURES: u32 = 0x8000_0001;
/// `PSCI_VERSION`.
const VERSION: u32 = 0x8400_0000;
/// `CPU_SUSPEND`.
const SUSPEND: u32 = 0x8400_0001;
/// `CPU_OFF`.
const STOP_VCPU: u32 = 0x8400_0002;
/// `CPU_ON`.
const START_VCPU: u32 = 0x8400_0003;
/// `AFFINITY_INFO`.
const VCPU_STATE: u32 = 0x8400_0004;
/// `MIGRATE_INFO_TYPE`.
const TRUSTED_SYSTEM: u32 = 0x8400_0006;
/// `SYSTEM_OFF`.
const POWER_OFF: u32 = 0x8400_0008;
/// `SYSTEM_RESET`.
const RESET: u32 = 0x8400_0009;
/// `PSCI_FEATURES`.
const FEATURES: u32 = 0x8400_000a;

/// The functions with 64-bit arguments, which also exist with 32-bit arguments.
const WIDE_FUNCTIONS: [u32; 3] = [SUSPEND, START_VCPU, VCPU_STATE];

/// A result of a function.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Status {
    /// The function has succeeded.
    Success,
    /// The function does not exist.
    NotSupported,
    /// An argument is invalid.
    InvalidParameters,
    /// The vCPU runs already.
    AlreadyOn,
    /// The vCPU is about to start.
    OnPending,
}

impl From<Status> for u64 {
    fn from(status: Status) -> Self {
        let number: i64 = match status {
            Status::Success => 0,
            Status::NotSupported => -1,
            Status::InvalidParameters => -2,
            Status::AlreadyOn => -4,
            Status::OnPending => -5,
        };
        number.cast_unsigned()
    }
}

/// A call of the guest.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Call {
    /// The number of the function, from X0.
    pub(crate) function: u64,
    /// The arguments, from X1 to X3.
    pub(crate) arguments: [u64; 3],
}

/// The effect of a call on the vCPU that makes it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Outcome {
    /// The vCPU continues with this value in X0.
    Return(u64),
    /// The vCPU waits until another vCPU starts it.
    StopVcpu,
    /// The run of the vCPU ends for this reason.
    End(VcpuStop),
}

impl From<Status> for Outcome {
    fn from(status: Status) -> Self {
        Self::Return(status.into())
    }
}

/// Executes a call of the guest.
pub(crate) fn execute(call: &Call, vcpus: &VcpuStates) -> Outcome {
    // The upper half of the register is not part of the number.
    let Ok(number) = u32::try_from(call.function & u64::from(u32::MAX)) else {
        return Status::NotSupported.into();
    };
    if !is_supported(number) {
        return Status::NotSupported.into();
    }
    let is_wide = number & ARGUMENTS_64_BIT != 0;
    let [first, second, third] = call.arguments.map(|argument| {
        if is_wide {
            argument
        } else {
            argument & u64::from(u32::MAX)
        }
    });
    match number & !ARGUMENTS_64_BIT {
        CONVENTION_VERSION => Outcome::Return(0x1_0001),
        CONVENTION_FEATURES => {
            let known = [CONVENTION_VERSION, CONVENTION_FEATURES].map(u64::from);
            status_of_query(known.contains(&first)).into()
        }
        VERSION => Outcome::Return(0x1_0000),
        // The specification allows a wake-up at any time, so the vCPU may continue immediately.
        SUSPEND => Status::Success.into(),
        STOP_VCPU => Outcome::StopVcpu,
        START_VCPU => {
            let start = Start {
                entry: second,
                argument: third,
            };
            start_vcpu(vcpus, first, start).into()
        }
        VCPU_STATE => vcpu_state(vcpus, first, second),
        // No other operating system uses the vCPUs.
        TRUSTED_SYSTEM => Outcome::Return(2),
        POWER_OFF => Outcome::End(VcpuStop::PowerOff),
        RESET => Outcome::End(VcpuStop::Reset),
        FEATURES => {
            let is_known = u32::try_from(first).is_ok_and(is_supported);
            status_of_query(is_known).into()
        }
        _ => Status::NotSupported.into(),
    }
}

/// Returns whether a function exists.
fn is_supported(number: u32) -> bool {
    if number & ARGUMENTS_64_BIT != 0 {
        return WIDE_FUNCTIONS.contains(&(number & !ARGUMENTS_64_BIT));
    }
    matches!(
        number,
        CONVENTION_VERSION
            | CONVENTION_FEATURES
            | VERSION
            | SUSPEND
            | STOP_VCPU
            | START_VCPU
            | VCPU_STATE
            | TRUSTED_SYSTEM
            | POWER_OFF
            | RESET
            | FEATURES
    )
}

/// Returns the answer to the question whether a function exists.
fn status_of_query(is_known: bool) -> Status {
    if is_known {
        Status::Success
    } else {
        Status::NotSupported
    }
}

/// Starts a vCPU.
fn start_vcpu(vcpus: &VcpuStates, affinity: u64, start: Start) -> Status {
    match vcpus.start(affinity, start) {
        Ok(()) => Status::Success,
        Err(StartError::Unknown) => Status::InvalidParameters,
        Err(StartError::AlreadyOn) => Status::AlreadyOn,
        Err(StartError::InProgress) => Status::OnPending,
    }
}

/// Returns whether a vCPU runs. The level must be 0, which denotes a single vCPU. Later versions of
/// the interface no longer require others.
fn vcpu_state(vcpus: &VcpuStates, affinity: u64, level: u64) -> Outcome {
    let power = vcpus.power(affinity).filter(|_| level == 0);
    match power {
        Some(Power::On | Power::Withheld) => Outcome::Return(0),
        Some(Power::Off) => Outcome::Return(1),
        Some(Power::Starting(_)) => Outcome::Return(2),
        None => Status::InvalidParameters.into(),
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Returns a VM whose first vCPU runs, and whose second one is off.
    fn two_vcpus() -> VcpuStates {
        let states = VcpuStates::default();
        states.add(0).unwrap();
        states.add(1).unwrap();
        states.set_power(1, Power::Off);
        states
    }

    /// Executes a function.
    fn call(vcpus: &VcpuStates, function: u32, arguments: [u64; 3]) -> Outcome {
        let function = function.into();
        execute(
            &Call {
                function,
                arguments,
            },
            vcpus,
        )
    }

    #[test]
    fn a_vcpu_starts_another_one() {
        let vcpus = two_vcpus();
        let start = START_VCPU | ARGUMENTS_64_BIT;
        let state = VCPU_STATE | ARGUMENTS_64_BIT;
        assert_eq!(call(&vcpus, state, [1, 0, 0]), Outcome::Return(1));
        let arguments = [1, 0x1_0000_0000, 7];
        assert_eq!(call(&vcpus, start, arguments), Status::Success.into());
        assert_eq!(call(&vcpus, state, [1, 0, 0]), Outcome::Return(2));
        assert_eq!(call(&vcpus, start, arguments), Status::OnPending.into());
        let expected = Start {
            entry: 0x1_0000_0000,
            argument: 7,
        };
        assert_eq!(vcpus.power(1), Some(Power::Starting(expected)));
        let itself = call(&vcpus, start, [0, 0, 0]);
        assert_eq!(itself, Status::AlreadyOn.into());
        let unknown = call(&vcpus, start, [2, 0, 0]);
        assert_eq!(unknown, Status::InvalidParameters.into());
    }

    #[test]
    fn a_function_with_32_bits_ignores_the_upper_half() {
        let vcpus = two_vcpus();
        let arguments = [1 << 32 | 1, 0xf_0000_1000, 0xf_0000_0007];
        let outcome = call(&vcpus, START_VCPU, arguments);
        assert_eq!(outcome, Status::Success.into());
        let expected = Start {
            entry: 0x1000,
            argument: 7,
        };
        assert_eq!(vcpus.power(1), Some(Power::Starting(expected)));
    }

    #[test]
    fn the_machine_can_be_reset_and_powered_off() {
        let vcpus = two_vcpus();
        let end = |function| call(&vcpus, function, [0; 3]);
        assert_eq!(end(POWER_OFF), Outcome::End(VcpuStop::PowerOff));
        assert_eq!(end(RESET), Outcome::End(VcpuStop::Reset));
        assert_eq!(end(STOP_VCPU), Outcome::StopVcpu);
    }

    #[test]
    fn a_query_reports_the_supported_functions() {
        let vcpus = two_vcpus();
        let query = |function: u32| call(&vcpus, FEATURES, [function.into(), 0, 0]);
        assert_eq!(query(START_VCPU | ARGUMENTS_64_BIT), Outcome::Return(0));
        assert_eq!(query(CONVENTION_VERSION), Outcome::Return(0));
        // SYSTEM_RESET2, and a function without a variant for 64 bits.
        for unknown in [0x8400_0012, RESET | ARGUMENTS_64_BIT] {
            assert_eq!(query(unknown), Outcome::Return(u64::MAX));
            assert_eq!(call(&vcpus, unknown, [0; 3]), Outcome::Return(u64::MAX));
        }
    }

    proptest! {
        #[test]
        fn a_call_never_stops_another_vcpu(function: u64, arguments: [u64; 3]) {
            let vcpus = two_vcpus();
            let _ = execute(&Call { function, arguments }, &vcpus);
            prop_assert_eq!(vcpus.power(0), Some(Power::On));
        }
    }
}
