//! Memory of a VMM process, separated into guest memory and overhead.
//!
//! `/proc/<pid>/smaps` lists the memory of each mapping. Every mapping that is at least as large as
//! the guest memory is considered guest memory.

use std::ops::AddAssign;
use std::path::Path;
use std::{fs, io};

use crate::vmm::GuestSize;

/// A sum over the mappings of a process, in KiB.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Shares {
    /// The part in the mapping of the guest memory.
    guest: f64,
    /// The part in all other mappings.
    besides: f64,
}

/// Adds up the values with this name, such as `Pss:`, over the mappings in `smaps`. Returns `None`
/// if no mapping is large enough for the guest memory.
fn add_up(map: &str, guest_kib: f64, name: &str) -> Option<Shares> {
    let mut is_guest_memory = false;
    let mut found_guest_memory = false;
    let mut shares = Shares::default();
    for line in map.lines() {
        // The first line of each mapping is followed by its size.
        if let Some(size) = kib(line, "Size:") {
            is_guest_memory = size >= guest_kib;
            found_guest_memory |= is_guest_memory;
        } else if let Some(value) = kib(line, name) {
            if is_guest_memory {
                shares.guest += value;
            } else {
                shares.besides += value;
            }
        }
    }
    found_guest_memory.then_some(shares)
}

/// Returns the value of a line such as `Pss:    72 kB`, if the name matches.
fn kib(line: &str, name: &str) -> Option<f64> {
    line.strip_prefix(name)?
        .trim()
        .strip_suffix(" kB")?
        .parse()
        .ok()
}

/// Returns the proportional set size in MiB of all mappings except the guest memory, or `None` if
/// the guest memory was not found.
pub(crate) fn overhead_mib(map: &str, size: GuestSize) -> Option<f64> {
    add_up(map, size.memory_kib(), "Pss:").map(|shares| shares.besides / 1024.0)
}

/// The private memory of a process.
///
/// Pages of the program file are not included, even if no other process currently maps them: they
/// belong to the page cache, and the next process with the same program shares them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PrivateMemory {
    /// The private pages.
    pages: Shares,
    /// The page tables in KiB. A fork creates new ones for the child.
    page_tables: f64,
}

impl PrivateMemory {
    /// Measures the process with this directory under `/proc`.
    pub(crate) fn of(process: &Path, size: GuestSize) -> io::Result<Self> {
        let map = fs::read_to_string(process.join("smaps"))?;
        let status = fs::read_to_string(process.join("status"))?;
        Self::parse(&map, &status, size)
            .ok_or_else(|| io::Error::other("no mapping is large enough for the guest memory"))
    }

    /// Parses the files of a process.
    fn parse(map: &str, status: &str, size: GuestSize) -> Option<Self> {
        Some(Self {
            pages: add_up(map, size.memory_kib(), "Private_Dirty:")?,
            page_tables: status.lines().find_map(|line| kib(line, "VmPTE:"))?,
        })
    }

    /// Returns the private guest memory in MiB.
    pub(crate) fn guest_mib(self) -> f64 {
        self.pages.guest / 1024.0
    }

    /// Returns the other private memory in MiB, without the page tables.
    pub(crate) fn besides_guest_mib(self) -> f64 {
        self.pages.besides / 1024.0
    }

    /// Returns the size of the page tables in MiB.
    pub(crate) fn page_tables_mib(self) -> f64 {
        self.page_tables / 1024.0
    }
}

/// The usual measures of the memory of a process, in MiB. They include the guest memory, and
/// exclude all kernel memory, such as page tables.
#[expect(clippy::struct_field_names, reason = "every name carries its unit")]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Footprint {
    /// The resident set size (RSS): all pages that the process maps.
    pub(crate) resident_mib: f64,
    /// The proportional set size (PSS): each page divided by the number of processes that map it.
    pub(crate) proportional_mib: f64,
    /// The pages that no other process maps. They include pages of files.
    pub(crate) private_mib: f64,
}

impl Footprint {
    /// Measures the process with this directory under `/proc`.
    pub(crate) fn of(process: &Path) -> io::Result<Self> {
        let summary = fs::read_to_string(process.join("smaps_rollup"))?;
        Self::parse(&summary).ok_or_else(|| io::Error::other("a value is missing in smaps_rollup"))
    }

    /// Parses the content of `smaps_rollup`.
    fn parse(summary: &str) -> Option<Self> {
        let mib = |name| Some(summary.lines().find_map(|line| kib(line, name))? / 1024.0);
        Some(Self {
            resident_mib: mib("Rss:")?,
            proportional_mib: mib("Pss:")?,
            private_mib: mib("Private_Clean:")? + mib("Private_Dirty:")?,
        })
    }
}

impl AddAssign for Footprint {
    fn add_assign(&mut self, other: Self) {
        self.resident_mib += other.resident_mib;
        self.proportional_mib += other.proportional_mib;
        self.private_mib += other.private_mib;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MAP: &str = "\
7f4f22c00000-7f4f42c00000 rw-p 00000000 00:00 0
Size:             524288 kB
KernelPageSize:        4 kB
Pss:               79872 kB
Pss_Dirty:         79872 kB
Private_Clean:         0 kB
Private_Dirty:      2048 kB
7f4f42fff000-7f4f43200000 rw-p 00000000 00:00 0
Size:               2052 kB
Pss:                2048 kB
Pss_Dirty:          2048 kB
Private_Clean:         0 kB
Private_Dirty:       128 kB
7f4f43200000-7f4f4327d000 r--p 00000000 08:02 6064141 /vmms/cloud-hypervisor
Size:                500 kB
Pss:                 256 kB
Private_Clean:       128 kB
Private_Dirty:         0 kB
";

    const LARGER_GUEST: GuestSize = GuestSize {
        memory_mib: 1024,
        ..GuestSize::DEFAULT
    };

    #[test]
    fn the_overhead_excludes_guest_memory() {
        assert_eq!(overhead_mib(MAP, GuestSize::DEFAULT), Some(2.25));
    }

    #[test]
    fn a_map_without_guest_memory_is_refused() {
        assert_eq!(overhead_mib(MAP, LARGER_GUEST), None);
        assert_eq!(PrivateMemory::parse(MAP, "VmPTE: 4 kB", LARGER_GUEST), None);
    }

    #[test]
    fn footprints_are_parsed() {
        let summary = "00400000-7ffd rollup]\nRss: 2048 kB\nPss: 1024 kB\nPss_Dirty: 512 kB\n\
                       Private_Clean: 256 kB\nPrivate_Dirty: 256 kB\n";
        let mut total = Footprint::parse(summary).unwrap();
        total += total;
        let expected = Footprint {
            resident_mib: 4.0,
            proportional_mib: 2.0,
            private_mib: 1.0,
        };
        assert_eq!(total, expected);
        assert_eq!(Footprint::parse("Rss: 2048 kB\n"), None);
    }

    #[test]
    fn private_memory_excludes_the_program_file() {
        let status = "Name:\tkiln\nVmPTE:\t     256 kB\n";
        let memory = PrivateMemory::parse(MAP, status, GuestSize::DEFAULT).unwrap();
        assert_eq!(memory.guest_mib(), 2.0);
        assert_eq!(memory.besides_guest_mib(), 0.125);
        assert_eq!(memory.page_tables_mib(), 0.25);
    }
}
