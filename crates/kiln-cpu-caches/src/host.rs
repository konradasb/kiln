//! The caches of this host, as its kernel describes them.

#[cfg(target_os = "macos")]
mod sysctl;
#[cfg(any(test, not(target_os = "macos")))]
mod sysfs;

use std::sync::LazyLock;

use crate::CacheLevel;
#[cfg(target_os = "macos")]
use sysctl::read;

/// The caches of the host, which are constant.
static OF_HOST: LazyLock<Vec<CacheLevel>> = LazyLock::new(read);

/// Returns the levels of the caches of this host, starting with the first. The list is empty if the
/// host kernel does not know their sizes, as in some VMs. The first call requests them from the
/// kernel, which a confined process cannot do.
#[must_use]
pub fn of_host() -> &'static [CacheLevel] {
    &OF_HOST
}

/// Reads the caches of the first CPU.
#[cfg(not(target_os = "macos"))]
fn read() -> Vec<CacheLevel> {
    sysfs::read(std::path::Path::new("/sys/devices/system/cpu/cpu0/cache"))
}
