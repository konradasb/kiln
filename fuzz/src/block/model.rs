//! A driver without errors, whose disk is compared with a model.
//!
//! The other driver of this target breaks the protocol, so no result of its requests is certain.
//! This one sends only valid requests. The model is the content that the disk must have.

use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use arbitrary::{Arbitrary, Unstructured};
use kiln_block::Block;
use kiln_event_loop::{Step, Worker};
use kiln_virtio::{Device, DeviceUnderTest, SessionOrigin};

use crate::device_session::buffers;
use crate::reached::reached;

/// The size of a sector.
const SECTOR: usize = 512;

/// The maximum time until the device completes the requests in flight.
const DEADLINE: Duration = Duration::from_secs(5);

/// The number of parts of the RAM, each for one request in flight.
const PARTS: u64 = 16;

/// The distance between these parts, which is sufficient for a request of the whole disk.
const PART_SIZE: u64 = 0x2_0000;

/// The offset of the header and the status in a part. The data is before them.
const HEADER: u64 = PART_SIZE - 0x100;

/// The status of a successful request.
const OK: u8 = 0;

/// The status of a request that the device or the storage does not support.
const UNSUPPORTED: u8 = 2;

/// The status before the device writes it.
const UNKNOWN: u8 = 0xff;

/// An action of the driver.
#[derive(Arbitrary, Debug)]
enum Action {
    /// Sends a request.
    Send(Request),
    /// Waits for all requests in flight.
    Wait,
    /// Pauses and resumes the VM.
    Pause,
}

/// A valid request.
#[derive(Arbitrary, Debug)]
struct Request {
    /// The kind.
    kind: Kind,
    /// The queue.
    queue: u8,
    /// The first sector.
    first: u8,
    /// The number of sectors.
    count: u8,
    /// The offset of the data in its part of the RAM. A disk with direct I/O copies the data unless
    /// its address is aligned.
    offset: u8,
    /// The boundaries between the data buffers.
    cuts: [u16; 2],
}

/// The kind of a request.
#[derive(Arbitrary, Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    /// Reads sectors.
    Read,
    /// Writes sectors.
    Write,
    /// Replaces the content of sectors by zeros.
    WriteZeros,
    /// Discards sectors. Their content is undefined afterwards.
    Discard,
    /// Writes all data to the storage.
    Flush,
}

impl Kind {
    /// Returns the number of the request type.
    fn number(self) -> u32 {
        match self {
            Self::Read => 0,
            Self::Write => 1,
            Self::Flush => 4,
            Self::Discard => 11,
            Self::WriteZeros => 13,
        }
    }

    /// Returns whether the request changes sectors.
    fn is_change(self) -> bool {
        matches!(self, Self::Write | Self::WriteZeros | Self::Discard)
    }
}

/// A request in flight.
#[derive(Debug)]
struct Pending {
    /// The kind.
    kind: Kind,
    /// The queue.
    queue: usize,
    /// The head of the chain.
    head: u16,
    /// The sectors.
    sectors: Range<usize>,
    /// The expected content of the sectors before the request.
    previous: Vec<Option<Vec<u8>>>,
    /// The start of its part of the RAM.
    part: u64,
    /// The address of the data.
    data: u64,
}

/// The content of a disk.
#[derive(Debug)]
pub(super) struct Model {
    /// The content of each sector, or `None` if it is undefined.
    pub(super) sectors: Vec<Option<Vec<u8>>>,
    /// Whether the disk accepts changes.
    pub(super) is_writable: bool,
}

impl Model {
    /// Compares sectors with these bytes.
    fn check(&self, sectors: Range<usize>, bytes: &[u8]) {
        for (sector, bytes) in sectors.zip(bytes.chunks(SECTOR)) {
            if let Some(expected) = &self.sectors[sector] {
                assert!(
                    expected == bytes,
                    "sector {sector} begins with {:?} instead of {:?}",
                    &bytes[..4],
                    &expected[..4]
                );
            }
        }
    }
}

/// Performs arbitrary valid requests, and compares their results with the model. Then compares the
/// whole disk.
pub(super) fn run(
    device: Block,
    worker: &Arc<Worker>,
    model: &mut Model,
    input: &mut Unstructured<'_>,
) {
    let mut session = Session::start(device, worker, model);
    while !input.is_empty() {
        let Ok(action) = Action::arbitrary(input) else {
            break;
        };
        match action {
            Action::Send(request) => session.send(&request),
            Action::Wait => session.wait(),
            Action::Pause => {
                let queues = session.stop();
                session.device.resume(queues);
            }
        }
    }
    session.check_all();
}

/// Compares the whole disk with the model.
pub(super) fn check(device: Block, worker: &Arc<Worker>, model: &mut Model) {
    Session::start(device, worker, model).check_all();
}

/// A device in use.
struct Session<'run> {
    /// The device.
    device: DeviceUnderTest<Block>,
    /// The worker of the device.
    worker: &'run Arc<Worker>,
    /// The expected content. It includes the changes of the requests in flight, none of which
    /// overlap each other.
    model: &'run mut Model,
    /// The requests in flight.
    pending: Vec<Pending>,
    /// The number of requests until now.
    count: u64,
}

impl<'run> Session<'run> {
    /// Starts the device.
    fn start(device: Block, worker: &'run Arc<Worker>, model: &'run mut Model) -> Self {
        let features = device.features();
        Self {
            device: DeviceUnderTest::start_as(SessionOrigin::NewDriver, device, features),
            worker,
            model,
            pending: Vec::new(),
            count: 0,
        }
    }

    /// Sends a request. If it conflicts with one in flight, the requests in flight are completed
    /// first, because the device may reorder them.
    fn send(&mut self, request: &Request) {
        let size = self.model.sectors.len();
        let first = usize::from(request.first) % size;
        let count = usize::from(request.count) % (size - first) + 1;
        let sectors = match request.kind {
            Kind::Flush => 0..0,
            _ => first..first + count,
        };
        let conflicts = |other: &Pending| {
            let overlaps = other.sectors.start < sectors.end && sectors.start < other.sectors.end;
            overlaps && (other.kind.is_change() || request.kind.is_change())
        };
        let is_full = u64::try_from(self.pending.len()).unwrap() == PARTS;
        if is_full || self.pending.iter().any(conflicts) {
            self.wait();
        }

        let used = |part: &u64| self.pending.iter().any(|pending| pending.part == *part);
        let mut parts = (0..PARTS).map(|n| DeviceUnderTest::<Block>::DATA + n * PART_SIZE);
        let part = parts.find(|part| !used(part)).unwrap();
        let data = part + u64::from(request.offset);
        let first_sector = match request.kind {
            Kind::Read | Kind::Write => u64::try_from(sectors.start).unwrap(),
            Kind::WriteZeros | Kind::Discard | Kind::Flush => 0,
        };
        let header = [
            request.kind.number().to_le_bytes().to_vec(),
            vec![0; 4],
            first_sector.to_le_bytes().to_vec(),
        ];
        let status = part + HEADER + 0x80;
        self.device.write(part + HEADER, &header.concat());
        self.device.write(status, &[UNKNOWN]);
        self.count += 1;
        let content = self.content(request.kind, &sectors);
        self.device.write(data, &content);
        let size = u64::try_from(content.len()).unwrap();
        let mut readable = vec![(part + HEADER, 16)];
        let mut writable = Vec::new();
        let buffers = buffers(data, size, request.cuts.map(u64::from));
        if request.kind == Kind::Read {
            writable.extend(buffers);
        } else {
            readable.extend(buffers);
        }
        writable.push((status, 1));

        let previous = self.model.sectors[sectors.clone()].to_vec();
        if self.model.is_writable {
            self.change(request.kind, &sectors, &content);
        }
        let queue = usize::from(request.queue) % self.device.drivers.len();
        self.pending.push(Pending {
            kind: request.kind,
            queue,
            head: self.device.ask(queue, &readable, &writable),
            sectors,
            previous,
            part,
            data,
        });
    }

    /// Returns the data of a request, or the initial content of the buffer for a read. The content
    /// of each written sector is unique.
    fn content(&self, kind: Kind, sectors: &Range<usize>) -> Vec<u8> {
        match kind {
            Kind::Flush => Vec::new(),
            Kind::Read => vec![0xee; sectors.len() * SECTOR],
            Kind::Write => {
                let sectors = sectors.clone().flat_map(|sector| {
                    let sector = u64::try_from(sector).unwrap();
                    let number = self.count << 8 | sector;
                    number.to_le_bytes().repeat(SECTOR / 8)
                });
                sectors.collect()
            }
            Kind::WriteZeros | Kind::Discard => {
                let first = u64::try_from(sectors.start).unwrap();
                let count = u32::try_from(sectors.len()).unwrap();
                [
                    &first.to_le_bytes()[..],
                    &count.to_le_bytes(),
                    &0_u32.to_le_bytes(),
                ]
                .concat()
            }
        }
    }

    /// Changes the model like this request.
    fn change(&mut self, kind: Kind, sectors: &Range<usize>, content: &[u8]) {
        for (index, sector) in sectors.clone().enumerate() {
            self.model.sectors[sector] = match kind {
                Kind::Read | Kind::Flush => continue,
                Kind::Write => Some(content[index * SECTOR..][..SECTOR].to_vec()),
                Kind::WriteZeros => Some(vec![0; SECTOR]),
                Kind::Discard => None,
            };
        }
    }

    /// Completes all requests, and checks their results.
    fn wait(&mut self) {
        let deadline = Instant::now() + DEADLINE;
        while !self.pending.is_empty() {
            assert!(Instant::now() < deadline, "no answer: {:?}", self.pending);
            // An idle worker waits only for requests in flight.
            if self.worker.step(Duration::ZERO) == Step::Idle {
                self.worker.step(Duration::from_millis(1));
            }
            self.take_answers();
        }
    }

    /// Checks the results of the completed requests.
    fn take_answers(&mut self) {
        for queue in 0..self.device.drivers.len() {
            for (head, _) in self.device.drivers[queue].take_used().unwrap() {
                let is_this =
                    |pending: &Pending| pending.queue == queue && u32::from(pending.head) == head;
                let position = self.pending.iter().position(is_this).unwrap();
                let pending = self.pending.swap_remove(position);
                self.check_result(&pending);
            }
        }
    }

    /// Checks the result of a request.
    fn check_result(&mut self, pending: &Pending) {
        let status = self.device.read(pending.part + HEADER + 0x80, 1)[0];
        let is_clearing = matches!(pending.kind, Kind::WriteZeros | Kind::Discard);
        if status == UNSUPPORTED && is_clearing {
            // The request has had no effect.
            let sectors = pending.sectors.clone();
            self.model.sectors[sectors].clone_from_slice(&pending.previous);
            return;
        }
        let must_succeed = self.model.is_writable || !pending.kind.is_change();
        let is_expected = (status == OK) == must_succeed;
        assert!(
            is_expected,
            "status {status} of {:?} {:?}",
            pending.kind, pending.sectors
        );
        if status == OK && pending.kind.is_change() {
            reached("a change by a valid driver");
        }
        if pending.kind == Kind::Read {
            let size = pending.sectors.len() * SECTOR;
            let bytes = self.device.read(pending.data, size);
            self.model.check(pending.sectors.clone(), &bytes);
        }
    }

    /// Stops the device, which completes all requests in flight.
    fn stop(&mut self) -> Vec<kiln_virtio::ActiveQueue> {
        let mut stopping = self.device.device.stop();
        let deadline = Instant::now() + DEADLINE;
        let queues = loop {
            let step = self.worker.step(Duration::ZERO);
            if let Some(queues) = stopping.wait(Duration::ZERO) {
                break queues;
            }
            assert!(Instant::now() < deadline, "the device does not stop");
            if step == Step::Idle {
                self.worker.step(Duration::from_millis(1));
            }
        };
        self.take_answers();
        queues
    }

    /// Reads the whole disk, and stops the device. Then writes all data to the storage, as the VMM
    /// does when it stops a VM, because the driver may not have flushed it.
    fn check_all(mut self) {
        self.wait();
        self.send(&Request {
            kind: Kind::Read,
            queue: 0,
            first: 0,
            count: u8::try_from(self.model.sectors.len() - 1).unwrap(),
            offset: 0,
            cuts: [0; 2],
        });
        self.wait();
        self.stop();
        self.device.device.disk_writer().write(|| true).unwrap();
    }
}
