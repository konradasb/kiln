//! The 32-bit words that contain the CPU features.

/// A word of features.
#[derive(Debug)]
pub struct FeatureWord {
    /// The position of the word.
    pub place: Place,
    /// The bits that are not features, or that Kiln or the guest sets.
    pub ignored: u32,
    /// The known features, each with its bit.
    pub(crate) names: &'static [(u32, &'static str)],
}

/// The position of a word.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    /// A register of a CPUID leaf.
    Cpuid {
        /// The leaf (EAX).
        function: u32,
        /// The subleaf (ECX), for leaves that have subleaves.
        index: Option<u32>,
        /// The register that contains the word.
        register: Register,
    },
    /// A half of the MSR `IA32_ARCH_CAPABILITIES`, which lists the vulnerabilities that a processor
    /// does not have.
    Capabilities(Half),
}

/// An output register of CPUID.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Register {
    /// The register EAX.
    Eax,
    /// The register EBX.
    Ebx,
    /// The register ECX.
    Ecx,
    /// The register EDX.
    Edx,
}

/// Half of a 64-bit register.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Half {
    /// Bits 0 to 31.
    Low,
    /// Bits 32 to 63.
    High,
}

/// Returns the position of a word in a CPUID leaf.
pub(crate) const fn cpuid(function: u32, index: Option<u32>, register: Register) -> Place {
    Place::Cpuid {
        function,
        index,
        register,
    }
}

impl FeatureWord {
    /// Returns the name of the feature with this bit, if Kiln knows it.
    pub(crate) fn name(&self, bit: u32) -> Option<&'static str> {
        let mut names = self.names.iter();
        names
            .find(|(known, _)| *known == bit)
            .map(|(_, name)| *name)
    }
}
