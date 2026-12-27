//! The affinities of the vCPUs.

/// Returns the affinity of the vCPU with this index: the value of its register `MPIDR_EL1`, without
/// the bits that are constant.
///
/// KVM assigns the affinities. The lowest level has only 16 vCPUs, because one write to the register
/// for software-generated interrupts reaches 16 vCPUs at most.
#[must_use]
pub const fn vcpu_affinity(index: u32) -> u32 {
    (index & 0xf) | (index >> 4 & 0xff) << 8 | (index >> 12 & 0xff) << 16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_level_has_16_vcpus_at_most() {
        let affinities = [
            (0, 0),
            (15, 15),
            (16, 0x100),
            (254, 0xf0e),
            (4096, 0x1_0000),
        ];
        for (index, affinity) in affinities {
            assert_eq!(vcpu_affinity(index), affinity);
        }
    }
}
