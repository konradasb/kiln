//! The balloon device, whose driver names memory for the host to reclaim.

use std::sync::Arc;
use std::time::Duration;

use arbitrary::{Arbitrary, Unstructured};
use kiln_balloon::{Balloon, BalloonSettings};
use kiln_event_loop::Worker;
use kiln_units::ByteSize;
use kiln_virtio::Device;

use crate::device_session::{self, HostSide, Request};

/// The configuration space of the device, and the reports of the driver in it. The client requests
/// statistics and hints, but the driver never responds in time, so none are delivered.
struct Host;

impl HostSide<Balloon> for Host {
    fn act(&mut self, balloon: &Balloon, action: u8, content: &[u8]) {
        let first = content.first_chunk().copied().unwrap_or_default();
        match action % 8 {
            0 => drop(balloon.statistics(Duration::ZERO)),
            1 => balloon.set_target(ByteSize::from_kib(u32::from_le_bytes(first))),
            2 => drop(balloon.hint_free_memory(Duration::ZERO).unwrap()),
            3 => balloon.end_hinting(),
            4 => {
                // Accesses of the driver have at most 8 bytes, which can begin at any offset.
                if let Some((offset, data)) = content.split_first() {
                    let data = data.get(..8).unwrap_or(data);
                    balloon.write_configuration(u64::from(*offset % 16), data);
                }
            }
            5 => {
                let mut data = [0; 8];
                balloon.read_configuration(u64::from(first[0]), &mut data);
            }
            6 => balloon.restore_configuration(content),
            _ => assert!(balloon.size() < ByteSize::from_bytes(1 << 44)),
        }
    }

    fn take(&mut self) {}
}

/// Creates a request with page numbers, of which half are in RAM. On the other queues, the bytes
/// are statistics, or ranges of free pages.
fn page_numbers(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    let numbers = Vec::<u16>::arbitrary(bytes)?;
    let numbers = numbers.iter().map(|number| u32::from(*number % 0x800));
    Ok(Request {
        content: numbers.flat_map(u32::to_le_bytes).collect(),
        room: u32::from(u8::arbitrary(bytes)?) << 10,
    })
}

/// Runs arbitrary driver actions on a balloon.
pub fn balloon(data: &[u8]) {
    let mut input = Unstructured::new(data);
    let Ok(is_reporting) = bool::arbitrary(&mut input) else {
        return;
    };
    let worker = Arc::new(Worker::stepped().unwrap());
    let settings = BalloonSettings {
        target: ByteSize::from_mib(1),
        deflates_on_low_memory: true,
        is_reporting,
    };
    let device = Balloon::new(Arc::clone(&worker), settings).unwrap();
    device_session::run(device, &worker, &mut Host, page_numbers, &mut input);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Detects a target whose driver never reports a size.
    #[test]
    fn the_driver_reports_the_size_of_the_balloon() {
        let worker = Arc::new(Worker::stepped().unwrap());
        let settings = BalloonSettings {
            target: ByteSize::from_mib(1),
            deflates_on_low_memory: true,
            is_reporting: false,
        };
        let balloon = Balloon::new(worker, settings).unwrap();
        Host.act(&balloon, 4, &[4, 2, 0, 0, 0]);
        assert_eq!(balloon.size(), ByteSize::from_kib(8));
    }
}
