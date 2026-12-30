//! The requirements of a saved guest for the processor of a host.
//!
//! The machine state describes the processor in the registers of each vCPU. This module reads only
//! these registers, on every platform and for the snapshots of both architectures. The restore
//! itself compares the same properties (`kiln-cpu`).

use std::collections::HashMap;
use std::fmt::{self, Formatter};

use kiln_cpu_profile::{CpuVendor, DetectedArmProcessor, DetectedProcessor, MainId};
use kiln_units::HexBytes;
use serde::de::{IgnoredAny, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// The index of the register `IA32_ARCH_CAPABILITIES`.
const ARCH_CAPABILITIES: u32 = 0x10a;

/// The KVM ID of the aarch64 system register whose encoding consists of zeros and `op0` = 3. It is
/// `MIDR_EL1`.
const FIRST_SYSTEM_REGISTER: u64 = 0x6030_0000_0013_c000;

/// The CPU features that a host must have to restore a snapshot, and other requirements for its
/// processor. The names are those of CPU profiles.
#[derive(Debug, Eq, PartialEq, Serialize)]
pub(super) struct CpuRequirements {
    /// The vendor, for x86-64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) vendor: Option<CpuVendor>,
    /// The processor model, for aarch64.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) midr: Option<MainId>,
    /// The minimum size of physical addresses in bits.
    pub(super) address_bits: u32,
    /// The features.
    pub(super) features: Vec<String>,
    /// The positions of other features, for which this version of Kiln has no name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) unnamed_features: Vec<String>,
    /// The vulnerabilities that the host must not have, because the guest relies on their absence.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) excluded_vulnerabilities: Vec<String>,
}

/// The part of a saved vCPU that describes its processor.
#[derive(Debug, Deserialize)]
pub(super) struct SavedVcpu {
    /// The CPUID leaves, on x86-64.
    #[serde(default)]
    cpuid: Vec<CpuidLeaf>,
    /// The registers.
    state: SavedRegisters,
}

/// The registers of a saved vCPU.
#[derive(Debug, Deserialize)]
struct SavedRegisters {
    /// The model-specific registers, on x86-64.
    #[serde(default)]
    model: Vec<ModelRegister>,
    /// All registers, on aarch64.
    #[serde(default)]
    registers: Vec<ArmRegister>,
}

/// A CPUID leaf.
#[derive(Debug, Deserialize)]
struct CpuidLeaf {
    /// The input in EAX.
    function: u32,
    /// The input in ECX, if the result depends on it.
    index: Option<u32>,
    /// The output in EAX.
    eax: u32,
    /// The output in EBX.
    ebx: u32,
    /// The output in ECX.
    ecx: u32,
    /// The output in EDX.
    edx: u32,
}

/// A model-specific register.
#[derive(Debug, Deserialize)]
struct ModelRegister {
    /// The index.
    index: u32,
    /// The value.
    value: u64,
}

/// A register of an aarch64 vCPU.
#[derive(Debug, Deserialize)]
struct ArmRegister {
    /// The ID in KVM, in hexadecimal notation.
    id: String,
    /// The value, in little-endian byte order.
    value: HexBytes,
}

impl CpuRequirements {
    /// Returns the requirements of a guest with this vCPU. Returns `None` if the vCPU does not
    /// describe a processor of this architecture.
    pub(super) fn of(vcpu: &SavedVcpu, architecture: &str) -> Option<Self> {
        match architecture {
            "x86_64" if !vcpu.cpuid.is_empty() => Some(Self::on_x86_64(vcpu)),
            "aarch64" if !vcpu.state.registers.is_empty() => {
                Some(Self::on_aarch64(&vcpu.state.registers))
            }
            _ => None,
        }
    }

    /// Returns the requirements of an x86-64 guest.
    fn on_x86_64(vcpu: &SavedVcpu) -> Self {
        let answer = |function, index| {
            let mut leaves = vcpu.cpuid.iter();
            let leaf = leaves.find(|leaf| leaf.function == function && leaf.index == index)?;
            Some([leaf.eax, leaf.ebx, leaf.ecx, leaf.edx])
        };
        let mut registers = vcpu.state.model.iter();
        let capabilities = registers.find(|register| register.index == ARCH_CAPABILITIES);
        let detected = DetectedProcessor::read(answer, capabilities.map(|register| register.value));
        let features = detected.required_features();
        Self {
            vendor: Some(detected.vendor),
            midr: None,
            address_bits: detected.address_bits,
            features: features.names().map(str::to_owned).collect(),
            unnamed_features: features.unnamed().descriptions().collect(),
            excluded_vulnerabilities: detected.excluded_vulnerabilities().descriptions().collect(),
        }
    }

    /// Returns the requirements of an aarch64 guest.
    fn on_aarch64(registers: &[ArmRegister]) -> Self {
        let values: HashMap<u64, u64> = registers.iter().filter_map(ArmRegister::read).collect();
        let value = |id: u64| values.get(&id).copied();
        let detected = DetectedArmProcessor::read(value(FIRST_SYSTEM_REGISTER), |register| {
            let (crm, op2) = register.encoding();
            value(FIRST_SYSTEM_REGISTER | u64::from(crm) << 3 | u64::from(op2))
        });
        Self {
            vendor: None,
            midr: detected.main_id,
            address_bits: detected.address_bits,
            features: detected.features.names().map(str::to_owned).collect(),
            unnamed_features: Vec::new(),
            excluded_vulnerabilities: Vec::new(),
        }
    }
}

impl ArmRegister {
    /// Returns the ID and the value of a 64-bit register, and `None` for any other register.
    fn read(&self) -> Option<(u64, u64)> {
        let id = u64::from_str_radix(self.id.strip_prefix("0x")?, 16).ok()?;
        let value = self.value.as_bytes().try_into().ok()?;
        Some((id, u64::from_le_bytes(value)))
    }
}

/// Deserializes the first vCPU of a list, and skips the others.
pub(super) fn first_vcpu<'de, D: Deserializer<'de>>(
    vcpus: D,
) -> Result<Option<SavedVcpu>, D::Error> {
    vcpus.deserialize_seq(FirstVcpu)
}

/// Reads the first vCPU of a list.
struct FirstVcpu;

impl<'de> Visitor<'de> for FirstVcpu {
    type Value = Option<SavedVcpu>;

    fn expecting(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("a list of vCPUs")
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut vcpus: A) -> Result<Self::Value, A::Error> {
        let first = vcpus.next_element()?;
        while vcpus.next_element::<IgnoredAny>()?.is_some() {}
        Ok(first)
    }
}

#[cfg(test)]
mod tests {
    use kiln_cpu_profile::ArmIdRegister;
    use kiln_snapshot::read_state;
    use serde_json::{Value, json};

    use super::*;

    /// Returns the requirements of a guest with these vCPUs.
    fn requirements(architecture: &str, state: &Value) -> Option<CpuRequirements> {
        let vcpus = state.get("vcpus").cloned().unwrap_or(json!([]));
        let vcpu = first_vcpu(vcpus).unwrap()?;
        CpuRequirements::of(&vcpu, architecture)
    }

    #[test]
    fn the_snapshots_of_all_releases_name_their_features() {
        macro_rules! released {
            ($release:literal) => {
                (
                    $release,
                    &include_bytes!(concat!(
                        "../../../kiln-vmm/tests/snapshots/",
                        $release,
                        "/full/state"
                    ))[..],
                )
            };
        }
        for (release, state) in [released!("0.2"), released!("0.3"), released!("1.0")] {
            let (description, state) = read_state::<Value>(state).unwrap();
            let read = requirements(&description.architecture, &state).unwrap();
            assert_eq!(read.vendor, Some(CpuVendor::Intel), "{release}");
            assert!((36..=52).contains(&read.address_bits), "{read:?}");
            for name in ["sha_ni", "xsave", "kvm_clocksource", "nx", "rdcl_no"] {
                assert!(read.features.iter().any(|one| one == name), "{read:?}");
            }
            assert!(read.unnamed_features.is_empty(), "{read:?}");
            assert_eq!(read.excluded_vulnerabilities, ["rsba", "rrsba"]);
        }
    }

    #[test]
    fn an_aarch64_guest_requires_its_processor_model() {
        let register = |id: u64, value: u64| {
            let value = HexBytes::from(&value.to_le_bytes()[..]);
            json!({ "id": format!("{id:#x}"), "value": value })
        };
        let (crm, op2) = ArmIdRegister::Instructions0.encoding();
        assert_eq!((crm, op2), (6, 0));
        let registers = [
            register(0x6030_0000_0013_c000, 0x413f_d0c1),
            register(0x6030_0000_0013_c030, 2 << 4),
            register(0x6030_0000_0013_c038, 5),
            // A vector register has 16 bytes, and is ignored.
            json!({ "id": "0x6040000000100054", "value": "00".repeat(16) }),
        ];
        let vcpu = json!({ "state": { "run_state": "running", "registers": registers } });
        let read = requirements("aarch64", &json!({ "vcpus": [vcpu] })).unwrap();
        assert_eq!(
            serde_json::to_value(&read).unwrap(),
            json!({ "midr": "0x413fd0c1", "address_bits": 48, "features": ["aes", "pmull"] })
        );
    }

    #[test]
    fn a_state_without_a_processor_has_no_requirements() {
        for state in [
            json!({}),
            json!({ "vcpus": [] }),
            json!({ "vcpus": [{ "state": {} }] }),
        ] {
            for architecture in ["x86_64", "aarch64", "riscv64"] {
                assert_eq!(requirements(architecture, &state), None);
            }
        }
    }
}
