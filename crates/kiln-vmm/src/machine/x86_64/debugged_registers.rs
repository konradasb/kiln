//! The registers of a vCPU, for a debugger of the guest.

use kiln_debugger::{Architecture, HardwareSlots, Registers};
use kiln_hypervisor::{
    ExtendedRegisters, GeneralRegisters, HypervisorError, ModelRegister, SystemRegisters, Vcpu,
    VcpuRegisters,
};

use super::extended_registers::extended_register;

/// The model-specific register that `swapgs` exchanges with the base of GS.
const KERNEL_GS_BASE: u32 = 0xc000_0102;

/// The architecture for the debugger.
pub(in crate::machine) const DEBUGGED_ARCHITECTURE: Architecture = Architecture::X86_64;

/// All registers that a debugger can see.
struct Values {
    /// The general registers.
    general: GeneralRegisters,
    /// The system registers.
    system: SystemRegisters,
    /// The value of [`KERNEL_GS_BASE`].
    kernel_gs_base: u64,
    /// The floating-point and vector registers.
    extended: ExtendedRegisters,
}

impl Values {
    /// Reads the registers of a vCPU.
    fn read(vcpu: &dyn VcpuRegisters) -> Result<Self, HypervisorError> {
        let model_registers = vcpu.model_registers(&[KERNEL_GS_BASE])?;
        Ok(Self {
            general: vcpu.general_registers()?,
            system: vcpu.system_registers()?,
            kernel_gs_base: model_registers.first().map_or(0, |register| register.value),
            extended: vcpu.extended_registers()?,
        })
    }

    /// Returns the value of a register, or `None` if the vCPU does not have it.
    fn value(&self, name: &str) -> Option<u128> {
        if let Some(register) = extended_register(name) {
            return register.value(&self.extended);
        }
        let (general, system) = (&self.general, &self.system);
        let value = match name {
            "rax" => general.rax,
            "rbx" => general.rbx,
            "rcx" => general.rcx,
            "rdx" => general.rdx,
            "rsi" => general.rsi,
            "rdi" => general.rdi,
            "rbp" => general.rbp,
            "rsp" => general.rsp,
            "r8" => general.r8,
            "r9" => general.r9,
            "r10" => general.r10,
            "r11" => general.r11,
            "r12" => general.r12,
            "r13" => general.r13,
            "r14" => general.r14,
            "r15" => general.r15,
            "rip" => general.rip,
            "eflags" => general.rflags,
            "cs" => system.cs.selector.into(),
            "ss" => system.ss.selector.into(),
            "ds" => system.ds.selector.into(),
            "es" => system.es.selector.into(),
            "fs" => system.fs.selector.into(),
            "gs" => system.gs.selector.into(),
            "fs_base" => system.fs.base,
            "gs_base" => system.gs.base,
            "k_gs_base" => self.kernel_gs_base,
            "cr0" => system.cr0,
            "cr2" => system.cr2,
            "cr3" => system.cr3,
            "cr4" => system.cr4,
            "cr8" => system.cr8,
            "efer" => system.efer,
            _ => return None,
        };
        Some(value.into())
    }

    /// Changes the value of a register. Returns whether a debugger can change it.
    fn set_value(&mut self, name: &str, value: u128) -> bool {
        if let Some(register) = extended_register(name) {
            return register.set_value(&mut self.extended, value);
        }
        match (self.place(name), u64::try_from(value)) {
            (Some(place), Ok(value)) => {
                *place = value;
                true
            }
            _ => false,
        }
    }

    /// Returns the place of a register, or `None` if a debugger cannot change it. A segment
    /// selector alone is not sufficient to change a segment.
    fn place(&mut self, name: &str) -> Option<&mut u64> {
        let (general, system) = (&mut self.general, &mut self.system);
        Some(match name {
            "rax" => &mut general.rax,
            "rbx" => &mut general.rbx,
            "rcx" => &mut general.rcx,
            "rdx" => &mut general.rdx,
            "rsi" => &mut general.rsi,
            "rdi" => &mut general.rdi,
            "rbp" => &mut general.rbp,
            "rsp" => &mut general.rsp,
            "r8" => &mut general.r8,
            "r9" => &mut general.r9,
            "r10" => &mut general.r10,
            "r11" => &mut general.r11,
            "r12" => &mut general.r12,
            "r13" => &mut general.r13,
            "r14" => &mut general.r14,
            "r15" => &mut general.r15,
            "rip" => &mut general.rip,
            "eflags" => &mut general.rflags,
            "fs_base" => &mut system.fs.base,
            "gs_base" => &mut system.gs.base,
            "k_gs_base" => &mut self.kernel_gs_base,
            "cr0" => &mut system.cr0,
            "cr2" => &mut system.cr2,
            "cr3" => &mut system.cr3,
            "cr4" => &mut system.cr4,
            "cr8" => &mut system.cr8,
            "efer" => &mut system.efer,
            _ => return None,
        })
    }
}

/// Reads the registers of a vCPU.
pub(in crate::machine) fn debugged_registers(
    vcpu: &dyn Vcpu,
) -> Result<Registers, HypervisorError> {
    let values = Values::read(vcpu)?;
    Registers::read(DEBUGGED_ARCHITECTURE, |name| Ok(values.value(name)))
}

/// Changes the registers of a vCPU. Returns whether this is possible for all changed registers. If
/// not, the vCPU is unchanged.
pub(in crate::machine) fn set_debugged_registers(
    vcpu: &dyn Vcpu,
    registers: &Registers,
) -> Result<bool, HypervisorError> {
    let old = debugged_registers(vcpu)?;
    let mut values = Values::read(vcpu)?;
    let (general, system, kernel_gs_base) = (values.general, values.system, values.kernel_gs_base);
    let extended = values.extended.clone();
    for (name, value) in registers.changes_since(&old) {
        if !values.set_value(name, value) {
            return Ok(false);
        }
    }
    // The host validates the system and extended registers, so they are first.
    if values.system != system {
        vcpu.set_system_registers(&values.system)?;
    }
    if values.extended != extended {
        vcpu.set_extended_registers(&values.extended.area)?;
    }
    if values.kernel_gs_base != kernel_gs_base {
        vcpu.set_model_registers(&[ModelRegister {
            index: KERNEL_GS_BASE,
            value: values.kernel_gs_base,
        }])?;
    }
    if values.general != general {
        vcpu.set_general_registers(&values.general)?;
    }
    Ok(true)
}

/// Returns the number of hardware breakpoints, which is the same for all processors.
pub(in crate::machine) fn hardware_slots(_vcpu: &dyn Vcpu) -> HardwareSlots {
    HardwareSlots::Shared(4)
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use super::*;

    #[test]
    fn every_register_of_the_debugger_has_a_place_of_its_own() {
        let mut names = Vec::new();
        let read = |name| {
            names.push(name);
            Ok::<_, Infallible>(None)
        };
        Registers::read(DEBUGGED_ARCHITECTURE, read).unwrap();
        let mut values = Values {
            general: GeneralRegisters::default(),
            system: SystemRegisters::default(),
            kernel_gs_base: 0,
            extended: ExtendedRegisters {
                control: 7,
                area: vec![0; 4096],
            },
        };
        let mut constant = Vec::new();
        let mut changed = Vec::new();
        for (name, value) in names.into_iter().zip(1..) {
            assert!(values.value(name).is_some(), "{name}");
            // The tag word depends on the values of other registers.
            if name == "ftag" {
                continue;
            }
            if values.set_value(name, value) {
                changed.push((name, value));
            } else {
                constant.push(name);
            }
        }
        assert_eq!(constant, ["cs", "ss", "ds", "es", "fs", "gs"]);
        for (name, value) in changed {
            assert_eq!(values.value(name), Some(value), "{name}");
        }
    }
}
