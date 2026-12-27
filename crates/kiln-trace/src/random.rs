//! Random numbers for IDs.
//!
//! Each ID comes from the kernel. A generator in the process would return the same numbers in all
//! children of a forked VM.

/// Returns random bytes, or `None` if the host cannot provide them.
#[cfg(target_os = "linux")]
pub(crate) fn random_bytes<const COUNT: usize>() -> Option<[u8; COUNT]> {
    use rustix::rand::{GetRandomFlags, getrandom};

    let mut bytes = [0; COUNT];
    // The kernel returns up to 256 bytes at once.
    let count = getrandom(&mut bytes, GetRandomFlags::empty()).ok()?;
    (count == COUNT).then_some(bytes)
}

/// Returns random bytes, or `None` if the host cannot provide them.
#[cfg(not(target_os = "linux"))]
pub(crate) fn random_bytes<const COUNT: usize>() -> Option<[u8; COUNT]> {
    use std::fs::File;
    use std::io::Read;

    let mut bytes = [0; COUNT];
    let mut source = File::open("/dev/urandom").ok()?;
    source.read_exact(&mut bytes).ok()?;
    Some(bytes)
}
