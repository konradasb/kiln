//! The model-specific registers (MSRs) of a vCPU. Each processor model has a different set of
//! several hundred.

use kiln_hypervisor::{HypervisorError, ModelRegister};
use kvm_ioctls::VcpuFd;

use super::super::{KVM_MAX_MSR_ENTRIES, TIMER_DEADLINE, model_registers, msrs};
use super::refused;

/// The register `IA32_TIME_STAMP_COUNTER`.
const TIME_STAMP_COUNTER: u32 = 0x10;

/// Two read-only clocks of the Hyper-V interface: the running time of the vCPU, and the age of the
/// VM.
const HYPER_V_CLOCKS: [u32; 2] = [0x4000_0010, 0x4000_0020];

/// The register `MSR_KVM_ASYNC_PF_EN`, with which the guest enables notifications about missing
/// memory.
const ASYNCHRONOUS_PAGE_FAULTS: u32 = 0x4b56_4d02;

/// The registers `IA32_APIC_BASE` and `IA32_EFER`. KVM does not list them, because they belong to
/// the system registers.
const SYSTEM_REGISTERS: [u32; 2] = [0x1b, 0xc000_0080];

/// Returns whether the guest has enabled notifications about missing memory.
pub(super) fn has_asynchronous_page_faults(vcpu: &VcpuFd) -> bool {
    // KVM rejects the register if the processor model does not have this feature.
    model_registers(vcpu, &[ASYNCHRONOUS_PAGE_FAULTS])
        .is_ok_and(|registers| registers.iter().any(|register| register.value != 0))
}

/// Reads all registers that the vCPU has, except clocks.
pub(super) fn read(vcpu: &VcpuFd, indexes: &[u32]) -> Result<Vec<ModelRegister>, HypervisorError> {
    let is_clock = |index: u32| {
        [TIME_STAMP_COUNTER, TIMER_DEADLINE].contains(&index) || HYPER_V_CLOCKS.contains(&index)
    };
    let wanted = indexes.iter().filter(|index| !is_clock(**index));
    let unread = |index: &u32| ModelRegister {
        index: *index,
        value: 0,
    };
    let mut found = Vec::with_capacity(indexes.len());
    let hand_over = |batch: &[ModelRegister]| {
        let mut entries = msrs(batch)?;
        let count = vcpu
            .get_msrs(&mut entries)
            .map_err(refused("read model-specific registers"))?;
        let entries = entries.as_slice().iter().take(count);
        found.extend(entries.map(|entry| ModelRegister {
            index: entry.index,
            value: entry.data,
        }));
        Ok(count)
    };
    // KVM rejects registers that the processor does not have.
    for_each_batch(&wanted.map(unread).collect::<Vec<_>>(), hand_over, |_| {
        Ok(())
    })?;
    Ok(found)
}

/// Writes registers. The TSC is synchronised with the other vCPUs of the VM, and its deadline timer
/// is disabled.
///
/// # Errors
///
/// Fails if a register belongs to the system registers. KVM would accept a value that contradicts
/// them, and then refuse to restore the saved state of the vCPU.
///
/// Also fails if KVM rejects a value, with two exceptions:
///
/// - A read-only register is accepted if it already has the value.
/// - A register that does not exist on this host is accepted if its value is 0, because the guest
///   has not used it.
pub(super) fn write(vcpu: &VcpuFd, registers: &[ModelRegister]) -> Result<(), HypervisorError> {
    check(registers)?;
    // KVM interprets a write of 0 as a request for synchronisation with the VM.
    let clock = [TIME_STAMP_COUNTER, TIMER_DEADLINE].map(|index| ModelRegister { index, value: 0 });
    let registers: Vec<_> = clock.iter().chain(registers).copied().collect();
    let hand_over = |batch: &[ModelRegister]| {
        vcpu.set_msrs(&msrs(batch)?)
            .map_err(refused("write model-specific registers"))
    };
    for_each_batch(&registers, hand_over, |register| {
        match model_registers(vcpu, &[register.index]) {
            Ok(present) if present == [register] => Ok(()),
            Err(HypervisorError::ModelRegister { .. }) if register.value == 0 => Ok(()),
            _ => Err(HypervisorError::ModelRegister {
                action: "write",
                index: register.index,
            }),
        }
    })
}

/// Checks that no register belongs to the system registers.
fn check(registers: &[ModelRegister]) -> Result<(), HypervisorError> {
    let is_system_register = |register: &ModelRegister| SYSTEM_REGISTERS.contains(&register.index);
    if registers.iter().any(is_system_register) {
        return Err(HypervisorError::InvalidState {
            part: "list of model-specific registers",
        });
    }
    Ok(())
}

/// Passes registers to KVM in batches of the maximum size. `hand_over` returns the number of
/// processed registers. If this is less than the batch, KVM has rejected the next register. If
/// `leave_out` accepts this, the function continues with the register after it.
fn for_each_batch(
    registers: &[ModelRegister],
    mut hand_over: impl FnMut(&[ModelRegister]) -> Result<usize, HypervisorError>,
    mut leave_out: impl FnMut(ModelRegister) -> Result<(), HypervisorError>,
) -> Result<(), HypervisorError> {
    let mut rest = registers;
    while !rest.is_empty() {
        let batch = rest.get(..KVM_MAX_MSR_ENTRIES).unwrap_or(rest);
        let mut done = hand_over(batch)?;
        if let Some(refused) = batch.get(done) {
            leave_out(*refused)?;
            done = done.saturating_add(1);
        }
        rest = rest.get(done..).unwrap_or_default();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_refused_registers_are_left_out() {
        let registers: Vec<_> = (0..600)
            .map(|index| ModelRegister { index, value: 0 })
            .collect();
        let is_refused = |index: u32| [0, 1, 300, 599].contains(&index);
        let (mut taken, mut left_out) = (Vec::new(), Vec::new());
        let hand_over = |batch: &[ModelRegister]| {
            assert!(batch.len() <= KVM_MAX_MSR_ENTRIES);
            let good = batch.iter().take_while(|one| !is_refused(one.index));
            let before = taken.len();
            taken.extend(good.map(|one| one.index));
            Ok(taken.len() - before)
        };
        for_each_batch(&registers, hand_over, |register| {
            left_out.push(register.index);
            Ok(())
        })
        .unwrap();
        let expected: Vec<_> = (0..600).filter(|index| !is_refused(*index)).collect();
        assert_eq!(taken, expected);
        assert_eq!(left_out, [0, 1, 300, 599]);
    }

    #[test]
    fn system_registers_are_refused() {
        // `IA32_STAR` and `IA32_LSTAR`.
        let valid = [0xc000_0081, 0xc000_0082].map(|index| ModelRegister { index, value: 0 });
        check(&valid).unwrap();
        for index in SYSTEM_REGISTERS {
            let [first, _] = valid;
            check(&[first, ModelRegister { index, value: 0 }]).unwrap_err();
        }
    }

    #[test]
    fn a_required_register_ends_the_transfer() {
        let registers = [1, 2, 3].map(|index| ModelRegister { index, value: 0 });
        let error = HypervisorError::InvalidState { part: "test" };
        let mut error = Some(error);
        let result = for_each_batch(&registers, |_| Ok(1), |_| error.take().map_or(Ok(()), Err));
        result.unwrap_err();
    }
}
