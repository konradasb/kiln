//! The rules of the egress filter during a pass over the queue.

use kiln_packet_filter::{PacketFilter, Rules};

/// The rules of a filter, which are replaced between two frames of a pass if they have changed.
///
/// No lock is held during the pass. Its frames can be in guest memory that is missing after a
/// restore, and a change of the rules would otherwise wait for the server of this memory.
pub(super) struct LiveRules<'filter> {
    /// The filter.
    filter: &'filter PacketFilter,
    /// The number of changes of the filter before the rules were read.
    change_count: u64,
    /// The rules, or `None` if all frames are permitted.
    rules: Option<Rules<'filter>>,
}

impl<'filter> LiveRules<'filter> {
    /// Returns the current rules of a filter.
    pub(super) fn of(filter: &'filter PacketFilter) -> Self {
        Self {
            filter,
            change_count: filter.change_count(),
            rules: filter.rules(),
        }
    }

    /// Reads the rules again if they have changed.
    pub(super) fn update(&mut self) {
        if self.filter.change_count() != self.change_count {
            *self = Self::of(self.filter);
        }
    }

    /// Returns the rules since the last update, or `None` if all frames are permitted.
    pub(super) fn get(&self) -> Option<&Rules<'filter>> {
        self.rules.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use kiln_packet_filter::{Destination, Surroundings};

    use super::*;

    #[test]
    fn a_change_during_a_pass_applies_from_the_next_frame() {
        let surroundings = Surroundings {
            host: Ipv4Addr::new(198, 18, 0, 6),
            name_server: Ipv4Addr::new(198, 18, 0, 1),
        };
        let filter = PacketFilter::new(surroundings, vec![Destination::Everything]);
        let mut rules = LiveRules::of(&filter);
        assert!(rules.get().is_none());
        // The pass continues while the rules change.
        filter.allow_only(Vec::new());
        assert!(rules.get().is_none());
        rules.update();
        assert!(rules.get().is_some());
        filter.allow_only(vec![Destination::Everything]);
        rules.update();
        assert!(rules.get().is_none());
    }
}
