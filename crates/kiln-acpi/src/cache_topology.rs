//! The table of the processor topology and the CPU caches (PPTT).
//!
//! The table is a tree. Its root is the processor package, and its leaves are the vCPUs. Each node
//! refers to its caches of the lowest level, and each cache to that of the next level. The shared
//! last level belongs to the package. The private caches of all vCPUs are identical, so all vCPUs
//! refer to one description of them.

use crate::{AcpiError, ArmHardware, table};
use kiln_cpu_caches::{Cache, CacheKind, CacheLevel, CacheSharing};

/// The version of the table in ACPI 6.3, in which caches have no IDs.
const REVISION: u8 = 2;

/// The size of the entry of a cache.
const CACHE_SIZE: u8 = 24;

/// The size of the entry of a node, without its references to caches.
const NODE_SIZE: u8 = 20;

/// Returns the table, or `None` if the caches are unknown.
pub(crate) fn table(hardware: &ArmHardware) -> Result<Option<Vec<u8>>, AcpiError> {
    if hardware.caches.is_empty() {
        return Ok(None);
    }
    let (private, shared): (Vec<_>, Vec<_>) = hardware
        .caches
        .iter()
        .partition(|level| level.sharing == CacheSharing::Private);
    let mut tree = Tree::default();
    let shared = tree.add_caches(&shared)?;
    let package = tree.add_node(&Node::Package, &shared)?;
    let private = tree.add_caches(&private)?;
    for (index, _) in (0..).zip(&hardware.vcpus) {
        tree.add_node(&Node::Vcpu { package, index }, &private)?;
    }
    table::table(*b"PPTT", REVISION, &tree.content).map(Some)
}

/// The position of an entry from the start of the table. Zero is no entry.
type Reference = u32;

/// A node of the tree.
#[derive(Clone, Copy, Debug)]
enum Node {
    /// The package with all vCPUs.
    Package,
    /// A vCPU.
    Vcpu {
        /// The node of the package.
        package: Reference,
        /// The index of the vCPU, which is its ID in the namespace.
        index: u32,
    },
}

/// The entries of the table.
#[derive(Debug, Default)]
struct Tree {
    /// The content after the header.
    content: Vec<u8>,
}

impl Tree {
    /// Adds an entry.
    fn add(&mut self, entry: &[u8]) -> Result<Reference, AcpiError> {
        let position = table::HEADER_SIZE.saturating_add(self.content.len());
        self.content.extend(entry);
        u32::try_from(position).map_err(|_| AcpiError::TooLarge {
            limit: u32::MAX.into(),
        })
    }

    /// Adds the caches of consecutive levels. Returns the references to those of the first of these
    /// levels.
    fn add_caches(&mut self, levels: &[&CacheLevel]) -> Result<Vec<Reference>, AcpiError> {
        // The entry of a cache contains the reference to the next level, which is therefore added
        // first. All levels except the first one have a single cache.
        levels.iter().rev().try_fold(Vec::new(), |next, level| {
            let next = next.first().copied().unwrap_or_default();
            let caches = level.caches.iter();
            caches
                .map(|cache| self.add(&entry_of(cache, next)))
                .collect()
        })
    }

    /// Adds a node with these caches.
    fn add_node(&mut self, node: &Node, caches: &[Reference]) -> Result<Reference, AcpiError> {
        /// Flag: the node is a processor package.
        const PACKAGE: u32 = 1 << 0;
        /// Flag: the ID of the processor is valid.
        const HAS_ID: u32 = 1 << 1;
        /// Flag: the node has no children.
        const LEAF: u32 = 1 << 3;
        /// Flag: all processors below the node have the same implementation.
        const IDENTICAL: u32 = 1 << 4;
        let (flags, parent, id) = match *node {
            Node::Package => (PACKAGE | IDENTICAL, 0, 0),
            Node::Vcpu { package, index } => (HAS_ID | LEAF, package, index),
        };
        // There are at most two caches: those of the first level, or that of the last.
        let count = u8::try_from(caches.len()).unwrap_or(u8::MAX);
        let mut entry = vec![0, NODE_SIZE.saturating_add(count.saturating_mul(4)), 0, 0];
        let caches = caches.iter().copied();
        for number in [flags, parent, id, count.into()].into_iter().chain(caches) {
            entry.extend(number.to_le_bytes());
        }
        self.add(&entry)
    }
}

/// Returns the entry of a cache.
fn entry_of(cache: &Cache, next: Reference) -> Vec<u8> {
    /// Flags: the size, the type and the line size are valid.
    const HAS_PROPERTIES: u32 = 1 << 0 | 1 << 4 | 1 << 6;
    /// Flag: the number of sets is valid.
    const HAS_SETS: u32 = 1 << 1;
    /// Flag: the associativity is valid.
    const HAS_ASSOCIATIVITY: u32 = 1 << 2;
    let associativity = associativity_of(cache);
    let mut flags = HAS_PROPERTIES;
    if cache.sets.is_some() {
        flags |= HAS_SETS;
    }
    if associativity.is_some() {
        flags |= HAS_ASSOCIATIVITY;
    }
    let kind = match cache.kind {
        CacheKind::Data => 0,
        CacheKind::Instructions => 1 << 2,
        CacheKind::Unified => 1 << 3,
    };
    // The size is less than 4 GiB, and the line size less than 64 KiB.
    let size = u32::try_from(cache.size.as_u64()).unwrap_or(u32::MAX);
    let line_size = u16::try_from(cache.line_size.as_u64()).unwrap_or(u16::MAX);
    let mut entry = vec![1, CACHE_SIZE, 0, 0];
    for number in [flags, next, size, cache.sets.unwrap_or_default()] {
        entry.extend(number.to_le_bytes());
    }
    entry.extend([associativity.unwrap_or_default(), kind]);
    entry.extend(line_size.to_le_bytes());
    entry
}

/// Returns the number of lines in a set, or `None` if it is unknown or does not fit in its field.
fn associativity_of(cache: &Cache) -> Option<u8> {
    let bytes_per_way = cache.line_size.as_u64().checked_mul(cache.sets?.into())?;
    let ways = cache.size.as_u64().checked_div(bytes_per_way)?;
    u8::try_from(ways).ok()
}
