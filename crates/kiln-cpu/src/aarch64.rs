//! The processor that an aarch64 host offers to guests, and its restriction to a CPU profile.
//!
//! The features are those of a new vCPU, because a hypervisor can hide features of the processor
//! from all guests. All vCPUs of a VM share these registers, and they are constant after the first
//! vCPU has run.

mod description;
mod errors;

use std::fmt::{self, Display, Formatter};

use kiln_cpu_profile::{
    ArmFeatureSet, ArmIdRegister, CpuArchitecture, CpuProfile, DetectedArmProcessor, MainId,
    UnnamedFeatures, arm_address_bits, limit_arm_addresses,
};
use kiln_hypervisor::{
    FeatureRegister, Hypervisor, HypervisorError, RegisterId, Vcpu, VcpuFeatures, Vm,
    WritableFeatures,
};

pub use description::ProcessorDescription;
pub use errors::{ProfileMismatch, UnfitProcessor};

/// The number of bits of a field.
const FIELD_BITS: usize = 4;

/// The field `SVE` of [`ArmIdRegister::Processor0`].
const SCALABLE_VECTORS: u64 = 0xf << 32;

/// The features of a vCPU.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProcessorFeatures {
    /// The model.
    main_id: MainId,
    /// The feature registers.
    registers: FeatureRegisters,
}

/// The processor features that a host offers to guests, and their restriction.
#[derive(Clone, Debug)]
pub struct HostProcessor {
    /// The features of a vCPU without restrictions.
    offered: ProcessorFeatures,
    /// The bits of the registers that KVM lets the VMM change.
    writable: WritableFeatures,
}

/// A processor with the features of a profile.
#[derive(Clone, Debug)]
pub struct LimitedProcessor {
    /// The registers that differ from those of the host.
    changes: Vec<(ArmIdRegister, u64)>,
}

/// Feature fields of the host for which this version of Kiln has no name.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct UnnamedFields(Vec<(ArmIdRegister, usize)>);

/// The values of the feature registers, in the order of [`ArmIdRegister::ALL`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FeatureRegisters([u64; ArmIdRegister::ALL.len()]);

impl HostProcessor {
    /// Reads the features of this host.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor cannot return the features.
    pub fn read(hypervisor: &dyn Hypervisor) -> Result<Self, HypervisorError> {
        let all = ArmIdRegister::ALL.map(register_id);
        let ids: Vec<_> = all.into_iter().chain([RegisterId::MAIN_ID]).collect();
        let VcpuFeatures {
            registers,
            writable,
        } = hypervisor.vcpu_features(&ids)?;
        let value = |id| {
            let mut registers = registers.iter();
            let found = registers.find(|(one, _)| *one == id);
            let missing = HypervisorError::Register { action: "read", id };
            Ok(found.ok_or(missing)?.1)
        };
        Ok(Self {
            offered: ProcessorFeatures::read(value)?,
            writable,
        })
    }

    /// Reads the features of this host from an initialised vCPU that has not run yet.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor cannot return the features.
    pub fn of_new_vcpu(vm: &dyn Vm, vcpu: &dyn Vcpu) -> Result<Self, HypervisorError> {
        Ok(Self {
            offered: ProcessorFeatures::of_new_vcpu(vcpu)?,
            writable: vm.writable_features()?,
        })
    }

    /// Returns the features of a vCPU without restrictions.
    #[must_use]
    pub fn features(&self) -> &ProcessorFeatures {
        &self.offered
    }

    /// Returns the profile of this host, and the features that the profile omits because Kiln has
    /// no name for them.
    #[must_use]
    pub fn profile(&self) -> (CpuProfile, UnnamedFields) {
        let ProcessorFeatures { main_id, registers } = self.offered;
        let features = registers.features();
        let profile = CpuProfile::of_arm_host(main_id, self.offered.address_bits(), features);
        let mut unnamed = Vec::new();
        for (register, value) in registers.iter() {
            let named = features.limit(register, value, UnnamedFeatures::Hidden);
            let hidden = (value ^ named) & self.writable_bits(register);
            let fields = (0..u64::BITS).step_by(FIELD_BITS).zip(0..);
            let fields = fields.filter(|(shift, _)| hidden >> shift & 0xf != 0);
            unnamed.extend(fields.map(|(_, field)| (register, field)));
        }
        (profile, UnnamedFields(unnamed))
    }

    /// Returns this processor, restricted to the features of a profile.
    ///
    /// # Errors
    ///
    /// Fails if the host does not support the whole profile, or if the hypervisor cannot hide a
    /// feature or limit the physical addresses.
    pub fn limited_to(&self, profile: &CpuProfile) -> Result<LimitedProcessor, ProfileMismatch> {
        if profile.architecture != CpuArchitecture::Aarch64 {
            return Err(ProfileMismatch::OtherArchitecture);
        }
        let ProcessorFeatures {
            main_id: host,
            registers,
        } = self.offered;
        if let Some(profile) = profile.midr.filter(|wanted| *wanted != host) {
            return Err(ProfileMismatch::OtherModel { profile, host });
        }
        let chosen = profile.choose_on_arm(registers.features());
        let chosen = chosen.map_err(ProfileMismatch::Lacks)?;
        let host = self.offered.address_bits();
        if let Some(profile) = profile.address_bits.filter(|bits| *bits > host) {
            return Err(ProfileMismatch::ShorterAddresses { profile, host });
        }

        let mut limited = registers;
        for (register, value) in limited.iter_mut() {
            let mut wanted = chosen.limit(register, *value, profile.unnamed_features());
            if let Some(bits) = profile.address_bits
                && register == ArmIdRegister::Memory0
            {
                wanted = limit_arm_addresses(wanted, bits);
            }
            let writable = self.writable_bits(register);
            *value = wanted & writable | *value & !writable;
        }
        let visible = limited.features().without(chosen);
        if !visible.is_empty() {
            return Err(ProfileMismatch::NotHidden(visible));
        }
        let guest = arm_address_bits(limited.value(ArmIdRegister::Memory0));
        if let Some(profile) = profile.address_bits.filter(|bits| *bits < guest) {
            return Err(ProfileMismatch::AddressesNotLimited { profile, host });
        }
        let changes = limited.iter().zip(registers.0);
        let changes = changes.filter(|((_, limited), host)| limited != host);
        Ok(LimitedProcessor {
            changes: changes.map(|(limited, _)| limited).collect(),
        })
    }

    /// Returns the bits of a register that KVM lets the VMM change.
    fn writable_bits(&self, register: ArmIdRegister) -> u64 {
        let writable = self.writable.bits(feature_register(register));
        match register {
            // See `offers_scalable_vectors`.
            ArmIdRegister::Processor0 => writable | SCALABLE_VECTORS,
            _ => writable,
        }
    }
}

/// Returns whether a guest with this profile has SVE if the host supports it. If not, the vCPUs
/// must be created without SVE, because KVM accepts no write to its field afterwards.
#[must_use]
pub fn offers_scalable_vectors(profile: &CpuProfile) -> bool {
    let all = ArmFeatureSet::named(ArmFeatureSet::all_names());
    let vectors = ArmFeatureSet::named(["sve"]);
    let chosen = profile.choose_on_arm(all);
    chosen.is_ok_and(|chosen| vectors.without(chosen).is_empty())
}

impl ProcessorFeatures {
    /// Reads the features of this host from an initialised vCPU that has not run yet.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor cannot return the features.
    pub fn of_new_vcpu(vcpu: &dyn Vcpu) -> Result<Self, HypervisorError> {
        Self::read(|id| vcpu.register(id))
    }

    /// Reads the features with a function that returns the value of a register.
    fn read(
        value: impl Fn(RegisterId) -> Result<u64, HypervisorError>,
    ) -> Result<Self, HypervisorError> {
        Ok(Self {
            main_id: MainId::of_register(value(RegisterId::MAIN_ID)?),
            registers: FeatureRegisters::read(|register| value(register_id(register)))?,
        })
    }

    /// Checks that a guest with the processor `guest` can continue on this host. The features of a
    /// guest are constant, so the host must have all of them.
    ///
    /// # Errors
    ///
    /// Fails if the host is not compatible.
    pub fn check(&self, guest: &ProcessorDescription) -> Result<(), UnfitProcessor> {
        let host = self.main_id;
        // KVM rejects a saved state without the registers.
        let value = |register| guest.register(register_id(register));
        let guest = DetectedArmProcessor::read(guest.register(RegisterId::MAIN_ID), value);
        if let Some(guest) = guest.main_id.filter(|guest| *guest != host) {
            return Err(UnfitProcessor::OtherModel { guest, host });
        }
        let missing = guest.features.without(self.registers.features());
        if !missing.is_empty() {
            return Err(UnfitProcessor::Lacks(missing));
        }
        let (guest, host) = (guest.address_bits, self.address_bits());
        if guest > host {
            return Err(UnfitProcessor::ShorterAddresses { guest, host });
        }
        Ok(())
    }

    /// Returns the size of physical addresses in bits.
    fn address_bits(&self) -> u32 {
        arm_address_bits(self.registers.value(ArmIdRegister::Memory0))
    }
}

impl LimitedProcessor {
    /// Limits all vCPUs of a VM to the features of this processor. No vCPU may have run.
    ///
    /// # Errors
    ///
    /// Fails if the hypervisor rejects a value.
    pub fn apply(&self, first_vcpu: &dyn Vcpu) -> Result<(), HypervisorError> {
        let mut changes = self.changes.iter();
        changes.try_for_each(|(register, value)| {
            first_vcpu.set_register(register_id(*register), *value)
        })
    }
}

impl FeatureRegisters {
    /// Reads all registers.
    fn read(
        mut value: impl FnMut(ArmIdRegister) -> Result<u64, HypervisorError>,
    ) -> Result<Self, HypervisorError> {
        let mut registers = Self([0; ArmIdRegister::ALL.len()]);
        for (register, own) in registers.iter_mut() {
            *own = value(register)?;
        }
        Ok(registers)
    }

    /// Returns the registers with their values.
    fn iter(&self) -> impl Iterator<Item = (ArmIdRegister, u64)> {
        ArmIdRegister::ALL.into_iter().zip(self.0)
    }

    /// Returns the registers with references to their values.
    fn iter_mut(&mut self) -> impl Iterator<Item = (ArmIdRegister, &mut u64)> {
        ArmIdRegister::ALL.into_iter().zip(&mut self.0)
    }

    /// Returns the value of a register.
    fn value(&self, register: ArmIdRegister) -> u64 {
        let mut all = self.iter();
        all.find(|(one, _)| *one == register)
            .map_or(0, |(_, value)| value)
    }

    /// Returns the features with a name.
    fn features(&self) -> ArmFeatureSet {
        ArmFeatureSet::read(|register| self.value(register))
    }
}

impl UnnamedFields {
    /// Returns whether Kiln has names for all features.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Lists the fields by their position.
impl Display for UnnamedFields {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        for (position, (register, field)) in self.0.iter().enumerate() {
            if position > 0 {
                formatter.write_str(", ")?;
            }
            write!(formatter, "field {field} of {register}")?;
        }
        Ok(())
    }
}

/// Returns the ID of a register in KVM.
fn register_id(register: ArmIdRegister) -> RegisterId {
    feature_register(register).into()
}

/// Returns a register in the type of the hypervisor.
fn feature_register(register: ArmIdRegister) -> FeatureRegister {
    let (crm, op2) = register.encoding();
    FeatureRegister::new(crm, op2)
}

#[cfg(test)]
mod address_tests;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;
