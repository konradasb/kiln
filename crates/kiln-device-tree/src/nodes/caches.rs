//! The caches of the vCPUs.
//!
//! The first level is part of the node of a vCPU. Each further level has a node of its own, to
//! which the previous level refers. Linux recognises a shared cache by references to the same node.

use kiln_cpu_caches::{Cache, CacheKind, CacheLevel, CacheSharing};
use kiln_units::ByteSize;

use super::phandle;
use crate::tree::Node;

/// The caches of a machine.
pub(super) struct Caches<'a> {
    /// The levels, starting with the first.
    levels: &'a [CacheLevel],
    /// The number of vCPUs.
    vcpu_count: u32,
}

impl<'a> Caches<'a> {
    /// Returns the caches of a machine with this number of vCPUs.
    pub(super) fn new(levels: &'a [CacheLevel], vcpu_count: usize) -> Self {
        Self {
            levels,
            // KVM supports far fewer vCPUs.
            vcpu_count: u32::try_from(vcpu_count).unwrap_or(u32::MAX),
        }
    }

    /// Adds the first level and all private caches to the node of a vCPU.
    pub(super) fn describe_vcpu(&self, node: Node, vcpu: u32) -> Node {
        let Some(first) = self.levels.first() else {
            return node;
        };
        let node = describe(node, first);
        let node = self.refer_to_next(node, 1, vcpu);
        self.nodes(CacheSharing::Private, vcpu)
            .fold(node, Node::child)
    }

    /// Returns the nodes of the caches that all vCPUs share.
    pub(super) fn shared(&self) -> impl Iterator<Item = Node> {
        self.nodes(CacheSharing::AllVcpus, 0)
    }

    /// Returns the nodes of the caches after the first level that are shared in this way.
    fn nodes(&self, sharing: CacheSharing, vcpu: u32) -> impl Iterator<Item = Node> {
        let levels = (1..).zip(self.levels).skip(1);
        let levels = levels.filter(move |(_, level)| level.sharing == sharing);
        levels.map(move |(number, level)| {
            let node = Node::new(format!("l{number}-cache"))
                .text("compatible", "cache")
                .cells("cache-level", &[number])
                .cells("phandle", &[self.phandle(number, level, vcpu)]);
            self.refer_to_next(describe(node, level), number, vcpu)
        })
    }

    /// Adds the reference from the level with this number to the next one, if there is one.
    fn refer_to_next(&self, node: Node, number: u32, vcpu: u32) -> Node {
        let next = (1..).zip(self.levels).find(|(other, _)| *other > number);
        match next {
            Some((next, level)) => {
                node.cells("next-level-cache", &[self.phandle(next, level, vcpu)])
            }
            None => node,
        }
    }

    /// Returns the number of the node of a cache.
    fn phandle(&self, number: u32, level: &CacheLevel, vcpu: u32) -> u32 {
        let index = match level.sharing {
            CacheSharing::Private => vcpu,
            CacheSharing::AllVcpus => 0,
        };
        let previous = number.saturating_mul(self.vcpu_count);
        phandle::FIRST_CACHE
            .saturating_add(previous)
            .saturating_add(index)
    }
}

/// Adds the properties of all caches of a level to a node.
fn describe(node: Node, level: &CacheLevel) -> Node {
    level.caches.iter().fold(node, |node, cache| {
        let Cache {
            kind,
            size,
            line_size,
            sets,
        } = *cache;
        let (node, prefix) = match kind {
            CacheKind::Instructions => (node, "i-"),
            CacheKind::Data => (node, "d-"),
            CacheKind::Unified => (node.flag("cache-unified"), ""),
        };
        let node = node
            .cells(&format!("{prefix}cache-size"), &[cell(size)])
            .cells(&format!("{prefix}cache-line-size"), &[cell(line_size)]);
        match sets {
            Some(sets) => node.cells(&format!("{prefix}cache-sets"), &[sets]),
            None => node,
        }
    })
}

/// Returns a size in bytes as a 32-bit number.
fn cell(size: ByteSize) -> u32 {
    u32::try_from(size.as_u64()).unwrap_or(u32::MAX)
}
