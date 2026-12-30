//! Random bytes from the kernel.
//!
//! All random numbers of Kiln come directly from the kernel. A generator in the process would
//! return the same numbers in all children of a forked VM. The system calls work without opening a
//! file, which a confined thread cannot do.
#![deny(unsafe_code)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

use std::io;

/// Returns random bytes. Shortly after the boot of the host, this waits until the kernel has
/// collected enough entropy.
///
/// # Errors
///
/// Fails if the host cannot provide random numbers.
pub fn random_bytes<const COUNT: usize>() -> io::Result<[u8; COUNT]> {
    let mut bytes = [0; COUNT];
    system::fill(&mut bytes)?;
    Ok(bytes)
}

/// Fills a buffer with random bytes, and never waits.
///
/// # Errors
///
/// Fails with [`io::ErrorKind::WouldBlock`] if the kernel has not collected enough entropy yet, or
/// if the host cannot provide random numbers. The content of the buffer is then unspecified.
pub fn fill_now(bytes: &mut [u8]) -> io::Result<()> {
    system::fill_now(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bytes_are_random() {
        assert_ne!(random_bytes::<16>().unwrap(), random_bytes().unwrap());
        assert_eq!(random_bytes().unwrap(), []);
        // Each kernel limits the size of one request, or can return fewer bytes.
        let mut long = vec![0; 1000];
        fill_now(&mut long).unwrap();
        for part in long.chunks(100) {
            assert!(part.iter().any(|byte| *byte != 0));
        }
    }
}
