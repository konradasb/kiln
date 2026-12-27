//! The main loop of the exporter: receives spans, and delivers them in batches.

use std::time::{Duration, Instant};

use kiln_trace::{MAX_RECORD_SIZE, SpanRecord};

use crate::delivery::Destination;
use crate::document::export_request;

/// The time during which spans are collected for a batch. This also limits the number of requests,
/// because a compromised VM process can send any number of spans.
const BATCH_TIME: Duration = Duration::from_secs(1);

/// The maximum number of spans in a batch.
const MAX_BATCH_SIZE: usize = 512;

/// The receiving side of the socket from the VM process.
pub(crate) trait SpanSource {
    /// Receives a packet, and waits for at most `timeout`, or without a limit.
    fn receive(&mut self, packet: &mut [u8], timeout: Option<Duration>) -> Received;

    /// Waits until all senders have closed their ends, for at most `timeout`. Returns whether they
    /// have. There can still be packets to receive.
    fn wait_for_end(&mut self, timeout: Duration) -> bool;
}

/// The result of a wait for a packet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Received {
    /// A packet of this size.
    Packet(usize),
    /// There was no packet within the time limit.
    Nothing,
    /// All senders have closed their ends, and there are no more packets.
    End,
}

/// Whether more spans can follow a batch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Continuation {
    /// The senders still exist.
    More,
    /// The batch is the last one.
    End,
}

/// Exports spans until all senders have closed their ends. `name` is that of the destination in
/// log messages.
pub(crate) fn export_all(
    source: &mut impl SpanSource,
    destination: &mut Destination,
    resource: &[(String, String)],
    name: &str,
) {
    loop {
        let (spans, continuation) = next_batch(source);
        if !spans.is_empty() {
            let count = spans.len();
            match export_request(resource, &spans) {
                Ok(request) => {
                    if let Err(error) = destination.deliver(&request) {
                        log::warn!("cannot export {count} spans to {name}: {error}");
                    }
                }
                Err(error) => log::error!("cannot serialise {count} spans: {error}"),
            }
        }
        if continuation == Continuation::End {
            return;
        }
    }
}

/// Waits for a span, and collects those that follow it.
fn next_batch(source: &mut impl SpanSource) -> (Vec<SpanRecord>, Continuation) {
    let mut spans = Vec::new();
    let mut packet = [0; MAX_RECORD_SIZE];
    let mut end = None;
    loop {
        let timeout = end.map(|end: Instant| end.saturating_duration_since(Instant::now()));
        if let Some(timeout) = timeout
            && spans.len() == MAX_BATCH_SIZE
        {
            source.wait_for_end(timeout);
            return (spans, Continuation::More);
        }
        match source.receive(&mut packet, timeout) {
            Received::Packet(count) => {
                end.get_or_insert_with(|| Instant::now() + BATCH_TIME);
                match serde_json::from_slice(packet.get(..count).unwrap_or_default()) {
                    Ok(span) => spans.push(span),
                    Err(error) => log::warn!("the VM process has sent an invalid span: {error}"),
                }
                // Invalid packets must not extend the batch.
                if timeout.is_some_and(|timeout| timeout.is_zero()) {
                    return (spans, Continuation::More);
                }
            }
            Received::Nothing => return (spans, Continuation::More),
            Received::End => return (spans, Continuation::End),
        }
    }
}

#[cfg(test)]
mod tests;
