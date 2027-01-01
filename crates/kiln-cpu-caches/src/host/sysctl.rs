//! The caches of a Mac, as its kernel describes them in the values of `sysctl`.
//!
//! A Mac has fast and efficient processor cores with different caches, and a vCPU can run on both.
//! The values without the name of a kind of cores are the smaller ones, those of the efficient
//! cores. macOS gives them to every program that does not ask for a kind.
//!
//! macOS describes no numbers of sets, and no cache after the second level.
#![expect(unsafe_code, reason = "no safe library provides this function")]

use std::ffi::CStr;
use std::ptr;

use kiln_units::ByteSize;

use crate::{Cache, CacheKind, CacheLevel, CacheSharing};

/// Reads the caches. The result is empty if a value is missing.
pub(super) fn read() -> Vec<CacheLevel> {
    levels(value).unwrap_or_default()
}

/// Returns the levels with the sizes that a function returns for their names.
fn levels(value: impl Fn(&CStr) -> Option<ByteSize>) -> Option<Vec<CacheLevel>> {
    let line_size = value(c"hw.cachelinesize")?;
    let cache = |kind, name| {
        Some(Cache {
            kind,
            size: value(name)?,
            line_size,
            sets: None,
        })
    };
    let first = CacheLevel {
        caches: vec![
            cache(CacheKind::Data, c"hw.l1dcachesize")?,
            cache(CacheKind::Instructions, c"hw.l1icachesize")?,
        ],
        sharing: CacheSharing::Private,
    };
    // A cluster of cores shares the second level.
    let second = CacheLevel {
        caches: vec![cache(CacheKind::Unified, c"hw.l2cachesize")?],
        sharing: CacheSharing::AllVcpus,
    };
    Some(vec![first, second])
}

/// Returns a size from the kernel, or `None` if it does not know the size or refuses the request.
fn value(name: &CStr) -> Option<ByteSize> {
    // Some values have 4 bytes, and others 8. All processors of Macs are little-endian.
    let mut value = 0_u64;
    let mut size = size_of_val(&value);
    // SAFETY: the kernel writes at most `size` bytes to `value`, and changes no setting.
    let result = unsafe {
        let target = (&raw mut value).cast();
        libc::sysctlbyname(name.as_ptr(), target, &raw mut size, ptr::null_mut(), 0)
    };
    (result == 0 && value != 0).then_some(ByteSize::from_bytes(value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_mac_has_two_levels() {
        let levels = read();
        let kinds = levels.iter().map(|level| {
            let kinds = level.caches.iter().map(|cache| cache.kind);
            kinds.collect::<Vec<_>>()
        });
        let expected = [
            vec![CacheKind::Data, CacheKind::Instructions],
            vec![CacheKind::Unified],
        ];
        assert!(kinds.eq(expected), "{levels:?}");
        for cache in levels.iter().flat_map(|level| &level.caches) {
            let sizes = ByteSize::from_kib(16)..ByteSize::from_mib(256);
            assert!(sizes.contains(&cache.size), "{cache:?}");
            assert!(cache.size.as_u64().is_multiple_of(cache.line_size.as_u64()));
        }
    }

    #[test]
    fn an_incomplete_description_is_ignored() {
        let value = |name: &CStr| (name != c"hw.l2cachesize").then_some(ByteSize::from_kib(64));
        assert_eq!(levels(value), None);
    }
}
