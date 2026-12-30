//! The file descriptors that a guest can occupy in the process of its VM.
//!
//! A guest causes open files, such as connections to host programs. The process also needs files
//! for clients of the API, snapshots, hotplug and forks, which must not depend on the guest.
//!
//! The kernel always assigns the lowest free descriptor. If the process closes each file for the
//! guest whose descriptor is too high, all higher descriptors therefore remain for the other
//! purposes. This needs no count of the files, and holds for all devices together.

use std::os::fd::AsRawFd;

use rustix::process::{Resource, getrlimit};

/// The number of descriptors that a guest cannot occupy. A request to the API can pass 253 files,
/// and the server can have 64 clients.
const RESERVED: u64 = 512;

/// The range of the descriptors that a guest can occupy.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GuestDescriptors {
    /// The first reserved descriptor.
    end: u64,
}

impl GuestDescriptors {
    /// Returns the range for the current limit of open files of this process. The seccomp filters
    /// do not permit the system call, so this must precede the confinement.
    #[must_use]
    pub fn of_this_process() -> Self {
        Self::of_limit(getrlimit(Resource::Nofile).current)
    }

    /// Returns the range for this limit of open files. `None` is no limit. At least 512
    /// descriptors are reserved, or half of them if the limit is below 1,024.
    #[must_use]
    pub fn of_limit(limit: Option<u64>) -> Self {
        let end = limit.map_or(u64::MAX, |limit| {
            limit.saturating_sub(RESERVED).max(limit / 2)
        });
        Self { end }
    }

    /// Returns whether a guest can occupy the descriptor of this file. Otherwise, the caller must
    /// close the file.
    #[must_use]
    pub fn include(self, file: &impl AsRawFd) -> bool {
        // An open file has no negative descriptor.
        u64::try_from(file.as_raw_fd()).is_ok_and(|descriptor| descriptor < self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_the_descriptors_is_reserved() {
        for (limit, end) in [(0, 0), (100, 50), (1024, 512), (1025, 513), (2048, 1536)] {
            let descriptors = GuestDescriptors::of_limit(Some(limit));
            assert_eq!(descriptors, GuestDescriptors { end }, "{limit}");
        }
    }

    #[test]
    fn a_reserved_descriptor_is_not_included() {
        let descriptors = GuestDescriptors { end: 2 };
        assert!(descriptors.include(&1));
        assert!(!descriptors.include(&2));
        assert!(GuestDescriptors::of_limit(None).include(&i32::MAX));
    }
}
