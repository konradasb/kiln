//! The types of the CPU caches in the registers of a vCPU.
//!
//! Linux takes the sizes of the caches from the device tree or the ACPI table PPTT, and their types
//! from the register `CLIDR_EL1`. Since Linux 6.3, KVM presents a simplified register to guests,
//! with one or two levels. Kiln therefore writes the types of the described caches into the
//! register. Otherwise, the guest would ignore the data cache of the first level.

use kiln_cpu_caches::{CacheKind, CacheLevel};
use kiln_hypervisor::{HypervisorError, RegisterId, Vcpu};

/// The maximum number of levels in `CLIDR_EL1`.
const MAXIMUM_LEVELS: u32 = 7;

/// The number of bits for the type of a level in `CLIDR_EL1`.
const TYPE_BITS: u32 = 3;

/// Sets the types of the caches that a vCPU reports, if they are known.
///
/// # Errors
///
/// Fails if the hypervisor does not return the register.
pub(super) fn set_types(vcpu: &dyn Vcpu, levels: &[CacheLevel]) -> Result<(), HypervisorError> {
    if levels.is_empty() {
        return Ok(());
    }
    let old = vcpu.register(RegisterId::CACHE_LEVELS)?;
    let new = with_types(old, levels);
    if new != old {
        // Before Linux 6.3, the register is that of the host, and constant. A guest without the
        // correct types only lacks information.
        let _ = vcpu.set_register(RegisterId::CACHE_LEVELS, new);
    }
    Ok(())
}

/// Returns the value of `CLIDR_EL1` with the types of these caches. The other fields describe the
/// cache maintenance that KVM requires from the guest, and remain unchanged.
fn with_types(register: u64, levels: &[CacheLevel]) -> u64 {
    let all = (1 << (MAXIMUM_LEVELS * TYPE_BITS)) - 1;
    let types = levels.iter().zip(0..MAXIMUM_LEVELS);
    types.fold(register & !all, |register, (level, index)| {
        let kinds = level.caches.iter().map(|cache| match cache.kind {
            CacheKind::Instructions => 1,
            CacheKind::Data => 2,
            CacheKind::Unified => 4,
        });
        register | kinds.fold(0, |kinds, kind| kinds | kind) << (index * TYPE_BITS)
    })
}

#[cfg(test)]
mod tests {
    use kiln_cpu_caches::{Cache, CacheSharing};
    use kiln_units::ByteSize;

    use super::*;

    #[test]
    fn only_the_types_change() {
        let level = |kinds: &[CacheKind]| CacheLevel {
            caches: kinds
                .iter()
                .map(|kind| Cache {
                    kind: *kind,
                    size: ByteSize::from_kib(64),
                    line_size: ByteSize::from_bytes(64),
                    sets: Some(256),
                })
                .collect(),
            sharing: CacheSharing::Private,
        };
        let unified = level(&[CacheKind::Unified]);
        let first = level(&[CacheKind::Data, CacheKind::Instructions]);
        let levels = [first, unified.clone(), unified];
        let register = 0b10 << 24 | 0b100_001;
        assert_eq!(with_types(register, &levels), 0b10 << 24 | 0b100_100_011);
    }
}
