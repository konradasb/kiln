//! Log of VM events for event streams.

use std::collections::VecDeque;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kiln_units::rfc3339;

use crate::{Change, Event};

/// The number of events to keep for clients that connect late or reconnect.
const CAPACITY: usize = 256;

/// The newest events of a VM.
#[derive(Clone, Debug, Default)]
pub struct EventLog {
    /// The events, oldest first.
    events: VecDeque<RecordedEvent>,
    /// The last discarded event.
    last_dropped: Option<RecordedEvent>,
    /// Whether the log is complete.
    is_closed: bool,
}

/// An event without the text of its time, which only a client needs.
#[derive(Clone, Debug)]
struct RecordedEvent {
    /// The number of the event.
    id: u64,
    /// The time of the event since 1970.
    since_1970: Duration,
    /// The change of the VM.
    change: Change,
}

impl RecordedEvent {
    /// Returns the document for clients, with this change.
    fn document(&self, change: Change) -> Event {
        Event {
            id: self.id,
            time: rfc3339(self.since_1970),
            change,
        }
    }
}

impl EventLog {
    /// Returns an empty log.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends an event.
    pub fn record(&mut self, change: Change) {
        let since_1970 = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let now = u64::try_from(since_1970.as_millis()).unwrap_or(u64::MAX);
        // A stopped VM starts again in a new process, which does not know the previous events.
        // Numbers based on the time are larger than theirs.
        let after_last = self.events.back().map(|last| last.id.saturating_add(1));
        self.events.push_back(RecordedEvent {
            id: now.max(after_last.unwrap_or_default()),
            since_1970,
            change,
        });
        if self.events.len() > CAPACITY {
            self.last_dropped = self.events.pop_front();
        }
    }

    /// Closes the log of a deleted VM. Event streams end after the last event.
    pub fn close(&mut self) {
        self.is_closed = true;
    }

    /// Returns whether the log is closed.
    pub(crate) fn is_closed(&self) -> bool {
        self.is_closed
    }

    /// Returns the event after the one with this number, or the first event without a number. If
    /// events in between were discarded, returns an event that reports this.
    ///
    /// A number after that of the newest event is from another process, on a host whose clock is
    /// ahead of this one or was set back. All events are new to its client.
    pub(crate) fn after(&self, id: Option<u64>) -> Option<Event> {
        let newest = self.events.back()?.id;
        let id = id.filter(|id| *id <= newest);
        let is_new = |event: &&RecordedEvent| id.is_none_or(|id| event.id > id);
        if let Some(dropped) = self.last_dropped.as_ref().filter(is_new) {
            return Some(dropped.document(Change::Missed));
        }
        let event = self.events.iter().find(is_new)?;
        Some(event.document(event.change.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns all events for a client that has received the event with this number.
    fn read(log: &EventLog, mut id: Option<u64>) -> Vec<Event> {
        let mut events = Vec::new();
        while let Some(event) = log.after(id) {
            id = Some(event.id);
            events.push(event);
        }
        events
    }

    #[test]
    fn a_reconnected_client_receives_the_rest() {
        let mut log = EventLog::new();
        for change in [Change::Created, Change::Started, Change::Paused] {
            log.record(change);
        }
        let all = read(&log, None);
        let changes: Vec<_> = all.iter().map(|event| &event.change).collect();
        assert_eq!(
            changes,
            [&Change::Created, &Change::Started, &Change::Paused]
        );
        assert!(all.is_sorted_by(|one, next| one.id < next.id), "{all:?}");
        assert_eq!(read(&log, Some(all[0].id)), all[1..]);
        assert_eq!(read(&log, Some(all[2].id)), []);
        // For example an event of a previous process.
        assert_eq!(read(&log, Some(1)), all);
    }

    #[test]
    fn an_event_number_of_a_host_with_a_later_clock_hides_no_events() {
        let mut log = EventLog::new();
        let number = u64::MAX;
        assert_eq!(read(&log, Some(number)), []);
        log.record(Change::Created);
        log.record(Change::Started);
        assert_eq!(read(&log, Some(number)), read(&log, None));
    }

    #[test]
    fn discarded_events_are_reported() {
        let mut log = EventLog::new();
        log.record(Change::Created);
        let first = read(&log, None)[0].id;
        for _ in 0..CAPACITY {
            log.record(Change::Paused);
            log.record(Change::Resumed);
        }
        for id in [None, Some(first)] {
            let events = read(&log, id);
            assert_eq!(events.len(), CAPACITY + 1);
            assert_eq!(events[0].change, Change::Missed);
            assert!(
                events[1..]
                    .iter()
                    .all(|event| event.change != Change::Missed)
            );
            assert!(events.is_sorted_by(|one, next| one.id < next.id));
        }
    }

    #[test]
    fn event_times_are_rfc_3339() {
        let mut log = EventLog::new();
        log.record(Change::Created);
        let time = &read(&log, None)[0].time;
        let shape: String = time
            .chars()
            .map(|letter| if letter.is_ascii_digit() { '0' } else { letter })
            .collect();
        assert_eq!(shape, "0000-00-00T00:00:00.000Z");
    }
}
