//! The x86-64 processor as a guest detects it at its boot.
//!
//! The comparison before a restore and the output of `kiln snapshot inspect` use this type, so that
//! they cannot disagree.

use crate::feature_word::{Half, Place, Register};
use crate::{CpuVendor, FeatureSet};

/// The distance between the CPUID leaves of two hypervisor interfaces. A guest with the Hyper-V
/// interface finds the leaves of KVM at this distance from their usual numbers.
pub const HYPERVISOR_LEAF_DISTANCE: u32 = 0x100;

/// The leaf with the name of the processor's vendor.
const VENDOR: u32 = 0;

/// The leaf whose EDX declares `IA32_ARCH_CAPABILITIES`.
const MORE_FEATURES: u32 = 7;

/// The feature bit for the register `IA32_ARCH_CAPABILITIES`.
const HAS_ARCH_CAPABILITIES: u32 = 1 << 29;

/// The leaves of the first hypervisor interface.
const HYPERVISOR_LEAVES: std::ops::Range<u32> = 0x4000_0000..0x4000_0100;

/// The leaf that identifies a hypervisor interface.
const INTERFACE: u32 = 0x4000_0001;

/// The content of EAX in [`INTERFACE`] for the interface of Hyper-V.
const HYPER_V_SIGNATURE: u32 = u32::from_le_bytes(*b"Hv#1");

/// The leaf with the sizes of addresses.
const ADDRESS_SIZES: u32 = 0x8000_0008;

/// The registers EAX, EBX, ECX and EDX after the instruction `cpuid`.
pub type CpuidAnswer = [u32; 4];

/// The properties of an x86-64 processor that a guest detects only at its boot. A host that
/// continues the guest must match them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DetectedProcessor {
    /// The vendor.
    pub vendor: CpuVendor,
    /// The size of physical addresses in bits.
    pub address_bits: u32,
    /// The features, including those in `IA32_ARCH_CAPABILITIES`.
    pub features: FeatureSet,
    /// Whether the processor has the register `IA32_ARCH_CAPABILITIES`. Without it, a guest derives
    /// the vulnerabilities from the processor model.
    has_arch_capabilities: bool,
}

impl DetectedProcessor {
    /// Reads the properties. `answer` returns the result of CPUID for a function and an index, or
    /// `None` for an unsupported one. `arch_capabilities` is the value of `IA32_ARCH_CAPABILITIES`,
    /// and is ignored if the processor does not declare this register.
    #[must_use]
    pub fn read(
        answer: impl Fn(u32, Option<u32>) -> Option<CpuidAnswer>,
        arch_capabilities: Option<u64>,
    ) -> Self {
        let interface = answer(INTERFACE, None).map(|[eax, ..]| eax);
        let has_hyper_v = interface == Some(HYPER_V_SIGNATURE);
        // A processor returns zeros for an unsupported leaf.
        let answer = |function: u32, index| {
            let is_moved = has_hyper_v && HYPERVISOR_LEAVES.contains(&function);
            let distance = if is_moved {
                HYPERVISOR_LEAF_DISTANCE
            } else {
                0
            };
            answer(function | distance, index).unwrap_or_default()
        };
        let [_, _, _, declared] = answer(MORE_FEATURES, Some(0));
        let is_declared = declared & HAS_ARCH_CAPABILITIES != 0;
        let arch_capabilities = arch_capabilities.filter(|_| is_declared);
        let features = FeatureSet::read(|place| match place {
            Place::Cpuid {
                function,
                index,
                register,
            } => part(answer(*function, *index), *register),
            Place::Capabilities(half) => half_of(arch_capabilities.unwrap_or(0), *half),
        });
        let [_, vendor, _, _] = answer(VENDOR, None);
        let [sizes, _, _, _] = answer(ADDRESS_SIZES, None);
        Self {
            vendor: CpuVendor::of_name(vendor),
            address_bits: sizes & 0xff,
            features,
            has_arch_capabilities: arch_capabilities.is_some(),
        }
    }

    /// Returns the features that a host must have.
    #[must_use]
    pub fn required_features(&self) -> FeatureSet {
        self.features.without(&FeatureSet::vulnerabilities())
    }

    /// Returns the vulnerabilities that a host must not have, because the guest relies on their
    /// absence.
    #[must_use]
    pub fn excluded_vulnerabilities(&self) -> FeatureSet {
        if self.has_arch_capabilities {
            FeatureSet::vulnerabilities().without(&self.features)
        } else {
            FeatureSet::default()
        }
    }
}

impl CpuVendor {
    /// Returns the vendor from EBX of the CPUID leaf 0, which contains the first letters of its
    /// name.
    #[must_use]
    pub fn of_name(letters: u32) -> Self {
        // The first letters of "AuthenticAMD" and "HygonGenuine".
        if [*b"Auth", *b"Hygo"].contains(&letters.to_le_bytes()) {
            Self::Amd
        } else {
            Self::Intel
        }
    }
}

/// Returns a register of an answer.
fn part([eax, ebx, ecx, edx]: CpuidAnswer, register: Register) -> u32 {
    match register {
        Register::Eax => eax,
        Register::Ebx => ebx,
        Register::Ecx => ecx,
        Register::Edx => edx,
    }
}

/// Returns one half of a 64-bit register.
fn half_of(register: u64, half: Half) -> u32 {
    let [low, high] = [register, register >> 32].map(|part| part & u64::from(u32::MAX));
    let part = match half {
        Half::Low => low,
        Half::High => high,
    };
    u32::try_from(part).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the properties of a processor with these leaves.
    fn detected(
        leaves: &[(u32, Option<u32>, CpuidAnswer)],
        capabilities: Option<u64>,
    ) -> DetectedProcessor {
        let answer = |function, index| {
            let mut leaves = leaves.iter();
            leaves.find_map(|(one, own, answer)| {
                ((*one, *own) == (function, index)).then_some(*answer)
            })
        };
        DetectedProcessor::read(answer, capabilities)
    }

    /// The leaves of an AMD processor with the register `IA32_ARCH_CAPABILITIES`.
    const AMD: [(u32, Option<u32>, CpuidAnswer); 3] = [
        (VENDOR, None, [7, u32::from_le_bytes(*b"Auth"), 0, 0]),
        (
            MORE_FEATURES,
            Some(0),
            [0, 1 << 5, 0, HAS_ARCH_CAPABILITIES],
        ),
        (ADDRESS_SIZES, None, [0x3030, 0, 0, 0]),
    ];

    #[test]
    fn the_leaves_describe_the_processor() {
        let processor = detected(&AMD, Some(1 << 0 | 1 << 2));
        assert_eq!(processor.vendor, CpuVendor::Amd);
        assert_eq!(processor.address_bits, 48);
        let expected = FeatureSet::named(["avx2", "rdcl_no"]);
        assert!(processor.required_features().contains(&expected));
        let names: Vec<_> = processor.required_features().names().collect();
        assert!(!names.contains(&"rsba"), "{names:?}");
        let excluded = processor.excluded_vulnerabilities();
        assert_eq!(excluded, FeatureSet::named(["rrsba"]));
    }

    #[test]
    fn an_undeclared_register_is_ignored() {
        let mut leaves = AMD;
        leaves[1].2[3] = 0;
        for processor in [detected(&leaves, Some(1)), detected(&AMD, None)] {
            assert!(!processor.features.contains(&FeatureSet::named(["rdcl_no"])));
            assert!(processor.excluded_vulnerabilities().is_empty());
        }
    }

    #[test]
    fn the_features_of_kvm_are_found_behind_the_hyper_v_interface() {
        let clock = FeatureSet::named(["kvm_clocksource"]);
        let direct = [(INTERFACE, None, [1, 0, 0, 0])];
        assert_eq!(detected(&direct, None).features, clock);
        let moved = [
            (INTERFACE, None, [HYPER_V_SIGNATURE, 0, 0, 0]),
            (INTERFACE | HYPERVISOR_LEAF_DISTANCE, None, [1, 0, 0, 0]),
        ];
        assert_eq!(detected(&moved, None).features, clock);
    }
}
