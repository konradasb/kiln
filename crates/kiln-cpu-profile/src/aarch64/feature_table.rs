//! The positions and names of the aarch64 features.
//!
//! The names are those of the Linux kernel, which `/proc/cpuinfo` and `lscpu` show. A feature
//! without a name in Linux has the name of the Arm Architecture Reference Manual in lower case,
//! without the prefix `FEAT_`.

use super::ArmIdRegister::{
    self, Instructions0, Instructions1, Instructions2, Instructions3, Memory0, Memory1, Memory2,
    Memory3, Processor0, Processor1, Processor2,
};

/// A feature, and its position in the registers.
#[derive(Clone, Copy, Debug)]
pub(super) struct ArmFeature {
    /// The name.
    pub(super) name: &'static str,
    /// The register.
    pub(super) register: ArmIdRegister,
    /// The lowest bit of the 4-bit field.
    pub(super) shift: u32,
    /// The lowest value of the field that includes the feature.
    pub(super) least: u64,
}

/// Returns a feature.
const fn feature(
    register: ArmIdRegister,
    shift: u32,
    least: u64,
    name: &'static str,
) -> ArmFeature {
    ArmFeature {
        name,
        register,
        shift,
        least,
    }
}

/// All features that a profile can contain. The features of a field are in ascending order.
pub(super) const FEATURES: &[ArmFeature] = &[
    // KVM offers this field through an option of the vCPU, not through a write to the register.
    feature(Processor0, 32, 1, "sve"),
    feature(Processor0, 48, 1, "dit"),
    feature(Processor0, 56, 1, "csv2"),
    feature(Processor0, 56, 2, "csv2_2"),
    feature(Processor0, 56, 3, "csv2_3"),
    feature(Processor0, 60, 1, "csv3"),
    feature(Processor1, 0, 1, "bti"),
    // Linux reports `ssbs` only if instructions can access the bit.
    feature(Processor1, 4, 1, "ssbs_pstate"),
    feature(Processor1, 4, 2, "ssbs"),
    feature(Processor1, 32, 1, "csv2_1p1"),
    feature(Processor1, 32, 2, "csv2_1p2"),
    feature(Processor1, 56, 1, "doublefault2"),
    feature(Processor2, 32, 1, "fpmr"),
    feature(Instructions0, 4, 1, "aes"),
    feature(Instructions0, 4, 2, "pmull"),
    feature(Instructions0, 8, 1, "sha1"),
    feature(Instructions0, 12, 1, "sha2"),
    feature(Instructions0, 12, 2, "sha512"),
    feature(Instructions0, 16, 1, "crc32"),
    feature(Instructions0, 20, 2, "atomics"),
    feature(Instructions0, 20, 3, "lse128"),
    feature(Instructions0, 28, 1, "asimdrdm"),
    feature(Instructions0, 32, 1, "sha3"),
    feature(Instructions0, 36, 1, "sm3"),
    feature(Instructions0, 40, 1, "sm4"),
    feature(Instructions0, 44, 1, "asimddp"),
    feature(Instructions0, 48, 1, "asimdfhm"),
    feature(Instructions0, 52, 1, "flagm"),
    feature(Instructions0, 52, 2, "flagm2"),
    feature(Instructions0, 56, 1, "tlbios"),
    feature(Instructions0, 56, 2, "tlbirange"),
    feature(Instructions0, 60, 1, "rng"),
    feature(Instructions1, 0, 1, "dcpop"),
    feature(Instructions1, 0, 2, "dcpodp"),
    feature(Instructions1, 12, 1, "jscvt"),
    feature(Instructions1, 16, 1, "fcma"),
    feature(Instructions1, 20, 1, "lrcpc"),
    feature(Instructions1, 20, 2, "ilrcpc"),
    feature(Instructions1, 20, 3, "lrcpc3"),
    feature(Instructions1, 32, 1, "frint"),
    feature(Instructions1, 36, 1, "sb"),
    feature(Instructions1, 40, 1, "specres"),
    feature(Instructions1, 40, 2, "specres2"),
    feature(Instructions1, 44, 1, "bf16"),
    feature(Instructions1, 44, 2, "ebf16"),
    feature(Instructions1, 48, 1, "dgh"),
    feature(Instructions1, 52, 1, "i8mm"),
    feature(Instructions1, 56, 1, "xs"),
    feature(Instructions1, 60, 1, "ls64"),
    feature(Instructions1, 60, 2, "ls64_v"),
    feature(Instructions1, 60, 3, "ls64_accdata"),
    feature(Instructions2, 0, 2, "wfxt"),
    feature(Instructions2, 4, 1, "rpres"),
    feature(Instructions2, 16, 1, "mops"),
    feature(Instructions2, 20, 1, "hbc"),
    feature(Instructions2, 28, 1, "clrbhb"),
    feature(Instructions2, 48, 1, "rprfm"),
    feature(Instructions2, 52, 1, "cssc"),
    feature(Instructions2, 52, 2, "cmpbr"),
    feature(Instructions2, 56, 1, "lut"),
    feature(Instructions3, 4, 1, "faminmax"),
    feature(Instructions3, 16, 1, "lsfe"),
    feature(Instructions3, 28, 1, "fprcvt"),
    feature(Memory0, 8, 1, "mixedend"),
    feature(Memory0, 16, 1, "mixedendel0"),
    feature(Memory0, 44, 1, "exs"),
    feature(Memory0, 60, 1, "ecv"),
    feature(Memory0, 60, 2, "ecv_poff"),
    // Arm uses the name `FEAT_HAFDBS` for both values.
    feature(Memory1, 0, 1, "haf"),
    feature(Memory1, 0, 2, "hafdbs"),
    feature(Memory1, 0, 3, "haft"),
    feature(Memory1, 12, 1, "hpds"),
    feature(Memory1, 12, 2, "hpds2"),
    feature(Memory1, 16, 1, "lor"),
    feature(Memory1, 20, 1, "pan"),
    feature(Memory1, 20, 2, "pan2"),
    feature(Memory1, 20, 3, "pan3"),
    feature(Memory1, 36, 2, "ets2"),
    feature(Memory1, 44, 1, "afp"),
    feature(Memory1, 48, 1, "ntlbpa"),
    feature(Memory1, 52, 1, "tidcp1"),
    feature(Memory1, 56, 1, "cmow"),
    feature(Memory1, 60, 1, "ecbhb"),
    feature(Memory2, 0, 1, "ttcnp"),
    feature(Memory2, 4, 1, "uao"),
    feature(Memory2, 8, 1, "lsmaoc"),
    feature(Memory2, 12, 1, "iesb"),
    feature(Memory2, 16, 1, "lva"),
    feature(Memory2, 28, 1, "ttst"),
    feature(Memory2, 32, 1, "uscat"),
    feature(Memory2, 48, 1, "ttl"),
    feature(Memory2, 52, 1, "bbml1"),
    feature(Memory2, 52, 2, "bbml2"),
    feature(Memory2, 60, 1, "e0pd"),
    feature(Memory3, 0, 1, "tcr2"),
    feature(Memory3, 4, 1, "sctlr2"),
    feature(Memory3, 8, 1, "s1pie"),
    feature(Memory3, 16, 1, "poe"),
];
