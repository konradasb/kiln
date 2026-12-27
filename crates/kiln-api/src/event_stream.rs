//! Encoding of events as Server-Sent Events.

use crate::{Event, EventLog};

/// The media type of an event stream.
pub(crate) const CONTENT_TYPE: &str = "text/event-stream";

/// The event stream of a client.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct EventStream {
    /// The name of the VM.
    pub(crate) vm: String,
    /// The number of the last event that the client has received.
    pub(crate) last_id: Option<u64>,
}

impl EventStream {
    /// Returns the next event as bytes, if there is one.
    pub(crate) fn take(&mut self, log: &EventLog) -> Option<Vec<u8>> {
        let event = log.after(self.last_id)?;
        self.last_id = Some(event.id);
        Some(to_bytes(&event))
    }
}

/// Encodes an event.
fn to_bytes(event: &Event) -> Vec<u8> {
    match serde_json::to_string(event) {
        // JSON escapes line breaks, so the document is a single line.
        Ok(document) => format!("id: {}\ndata: {document}\n\n", event.id).into_bytes(),
        Err(error) => {
            log::error!("cannot serialise an event: {error}");
            Vec::new()
        }
    }
}
