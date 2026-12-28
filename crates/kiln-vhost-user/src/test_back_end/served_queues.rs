//! The guest memory and the queues of the back end.
//!
//! The record of the requests in flight has one byte for each entry of the available ring, which is
//! 1 while the request is in flight.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::sync::atomic::Ordering;

use kiln_memory::{Backing, FileAccess, FileToAttach, GuestMemory, RamRange, WrittenRange};
use kiln_units::{ByteSize, GuestAddress};
use kiln_virtio::{Chain, Queue, QueueLayout, QueueState, features};
use rustix::event::{PollFd, PollFlags};
use rustix::fs::{MemfdFlags, memfd_create};
use zerocopy::FromBytes;

use super::{Controls, SECTOR, Service};
use crate::message::{
    LOGS_USED_RING, LOGS_WRITES, LogPlace, QueueAddresses, QueueNumber, RecordLayout, Region,
    RegionCount,
};

/// The maximum size of a queue, which determines its place in the record.
const MAX_QUEUE_SIZE: u64 = 1024;

/// The size of the pages in the log.
const PAGE_SIZE: u64 = 4096;

/// The guest memory and the queues.
pub(super) struct ServedQueues<'a> {
    /// The controls.
    controls: &'a Controls,
    /// The features that the driver has accepted.
    pub(super) features: u64,
    /// The guest memory.
    memory: Option<GuestMemory>,
    /// The regions of the memory.
    regions: Vec<Region>,
    /// The record of the requests in flight.
    pub(super) record: Option<File>,
    /// The log for writes to the memory.
    log: Option<File>,
    /// The descriptions of the queues.
    settings: BTreeMap<u32, Settings>,
    /// The running queues.
    running: BTreeMap<u32, RunningQueue>,
}

/// The description of a queue.
#[derive(Debug, Default)]
struct Settings {
    /// The size.
    size: u16,
    /// The addresses.
    addresses: [GuestAddress; 3],
    /// Whether writes to the used ring are logged.
    logs_used_ring: bool,
    /// The position of the next chain.
    position: u16,
    /// Interrupts the guest.
    interrupt: Option<File>,
}

/// A running queue.
struct RunningQueue {
    /// The queue.
    queue: Queue,
    /// The position of the next chain to take.
    position: u16,
    /// The requests in flight, with their positions.
    held: Vec<(u16, Chain)>,
    /// The event for new chains.
    notifications: File,
}

/// Adds pages to a log. The front end may remove entries at the same time. It then receives them
/// again.
fn add_to_log(log: &File, written: &WrittenRange) {
    let first = written.range.start.as_u64() / PAGE_SIZE;
    assert!(first.is_multiple_of(64));
    for (word, pages) in (first / 64..).zip(&written.pages) {
        if *pages != 0 {
            let mut logged = [0; 8];
            log.read_exact_at(&mut logged, word * 8).unwrap();
            let logged = u64::from_le_bytes(logged) | pages;
            log.write_all_at(&logged.to_le_bytes(), word * 8).unwrap();
        }
    }
}

/// Creates an empty record.
pub(super) fn new_record(wanted: RecordLayout) -> (RecordLayout, File) {
    let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
    let size = u64::from(wanted.queue_count) * MAX_QUEUE_SIZE;
    file.set_len(size).unwrap();
    (RecordLayout { size, ..wanted }, file)
}

/// Returns the index of a queue in a message with a file.
fn index_in(payload: &[u8]) -> u32 {
    let number = u64::read_from_bytes(payload).unwrap();
    u32::try_from(number).unwrap()
}

impl<'a> ServedQueues<'a> {
    /// Returns a value without queues.
    pub(super) fn new(controls: &'a Controls) -> Self {
        Self {
            controls,
            features: 0,
            memory: None,
            regions: Vec::new(),
            record: None,
            log: None,
            settings: BTreeMap::new(),
            running: BTreeMap::new(),
        }
    }

    /// Returns whether there is a running queue.
    pub(super) fn are_running(&self) -> bool {
        !self.running.is_empty()
    }

    /// Returns the events of all running queues.
    pub(super) fn events(&self) -> impl Iterator<Item = PollFd<'_>> {
        let events = self.running.values().map(|queue| &queue.notifications);
        events.map(|event| PollFd::new(event, PollFlags::IN))
    }

    /// Maps the guest memory: RAM, whose regions have the same file, and the images of pmem
    /// devices. Running queues without requests in flight no longer use the old mapping.
    pub(super) fn set_memory(&mut self, payload: &[u8], files: Vec<OwnedFd>) {
        let (count, regions) = RegionCount::read_from_prefix(payload).unwrap();
        self.regions = regions
            .chunks(size_of::<Region>())
            .map(|region| Region::read_from_bytes(region).unwrap())
            .collect();
        assert_eq!(usize::try_from(count.count).unwrap(), self.regions.len());
        assert_eq!(files.len(), self.regions.len());
        let files: Vec<_> = files.into_iter().map(File::from).collect();
        let inode = |file: &File| file.metadata().unwrap().ino();
        let ram = inode(&files[0]);
        let mut layout = Vec::new();
        let mut images = Vec::new();
        for (region, file) in self.regions.iter().zip(&files) {
            let start = GuestAddress::new(region.guest_address);
            let size = ByteSize::from_bytes(region.size);
            if inode(file) == ram {
                layout.push(RamRange { start, size });
            } else {
                images.push(FileToAttach {
                    file,
                    size,
                    access: FileAccess::ReadWrite,
                    start: Some(start),
                });
            }
        }
        let backing = Backing::File(files[0].try_clone().unwrap());
        let memory = GuestMemory::new(&layout, backing).unwrap();
        memory.attach_files(&images).unwrap();
        memory.track_written_pages();
        self.memory = Some(memory);
        // Many back ends lose the log with each new table.
        self.log = None;
        let mut running = std::mem::take(&mut self.running);
        for (index, queue) in &mut running {
            if queue.held.is_empty() {
                queue.queue = self.queue_at(*index, queue.position);
            }
        }
        self.running = running;
    }

    /// Returns a queue in the current memory, whose next chain has this position.
    fn queue_at(&self, index: u32, position: u16) -> Queue {
        let settings = &self.settings[&index];
        let [descriptors, available, used] = settings.addresses;
        let state = QueueState {
            layout: QueueLayout {
                size: settings.size,
                descriptors,
                available,
                used,
            },
            uses_event_index: self.features & features::EVENT_INDEX != 0,
            position,
        };
        Queue::new(self.memory.clone().unwrap(), &state).unwrap()
    }

    /// Sets the log for writes to the memory.
    pub(super) fn set_log(&mut self, payload: &[u8], file: OwnedFd) {
        let place = LogPlace::read_from_bytes(payload).unwrap();
        let file = File::from(file);
        assert_eq!(place.position, 0);
        assert_eq!(place.size, file.metadata().unwrap().len());
        // A log must cover the whole memory.
        let ends = self
            .regions
            .iter()
            .map(|region| region.guest_address + region.size);
        assert!(place.size * 8 * PAGE_SIZE >= ends.max().unwrap());
        self.log = Some(file);
    }

    /// Logs all writes since the last call, if the front end has requested this.
    fn log_writes(&self, index: u32, queue: &RunningQueue) {
        // The queue may use the memory of an earlier table.
        let memories = self.memory.iter().chain([queue.queue.memory()]);
        let written: Vec<_> = memories.flat_map(GuestMemory::take_written_pages).collect();
        // The front end enables the log first for the data and then for each used ring. Until it
        // has the replies, it does not rely on the log.
        if self.features & LOGS_WRITES == 0 || !self.settings[&index].logs_used_ring {
            return;
        }
        if let Some(log) = &self.log {
            for pages in &written {
                add_to_log(log, pages);
            }
        }
    }

    /// Sets the size of a queue.
    pub(super) fn set_size(&mut self, size: QueueNumber) {
        let settings = self.settings.entry(size.index).or_default();
        settings.size = size.number.try_into().unwrap();
    }

    /// Sets the position of a queue.
    pub(super) fn set_position(&mut self, position: QueueNumber) {
        let settings = self.settings.entry(position.index).or_default();
        settings.position = position.number.try_into().unwrap();
    }

    /// Sets the addresses of a queue.
    pub(super) fn set_addresses(&mut self, queue: QueueAddresses) {
        let guest_address = |address: u64| {
            let mut regions = self.regions.iter();
            let found = regions.find_map(|region| {
                let offset = address.checked_sub(region.front_end_address)?;
                (offset < region.size).then_some(region.guest_address + offset)
            });
            GuestAddress::new(found.unwrap())
        };
        let addresses = [queue.descriptors, queue.available, queue.used].map(guest_address);
        let settings = self.settings.entry(queue.index).or_default();
        settings.addresses = addresses;
        settings.logs_used_ring = queue.flags & LOGS_USED_RING != 0;
        assert_eq!(queue.log, addresses[2].as_u64());
    }

    /// Sets the event that interrupts the guest.
    pub(super) fn set_interrupt(&mut self, payload: &[u8], event: OwnedFd) {
        let settings = self.settings.entry(index_in(payload)).or_default();
        settings.interrupt = Some(event.into());
    }

    /// Starts a queue. The requests in the record are executed first.
    pub(super) fn start(&mut self, payload: &[u8], notifications: OwnedFd) {
        let index = index_in(payload);
        let settings = &self.settings[&index];
        let mut running = RunningQueue {
            queue: self.queue_at(index, settings.position),
            position: settings.position,
            held: Vec::new(),
            notifications: notifications.into(),
        };
        let marks = self.marks(index, settings.size);
        let count: u16 = marks.iter().map(|mark| u16::from(*mark)).sum();
        running.position = settings.position.wrapping_add(count);
        for distance in (1..=settings.size).rev() {
            let position = running.position.wrapping_sub(distance);
            if marks[usize::from(position % settings.size)] == 1 {
                let mut old = self.queue_at(index, position);
                running.held.push((position, old.pop().unwrap().unwrap()));
            }
        }
        self.complete(index, &mut running, 0);
        running.queue.continue_at(running.position);
        self.running.insert(index, running);
    }

    /// Returns the part of the record for a queue.
    fn marks(&self, index: u32, size: u16) -> Vec<u8> {
        let mut marks = vec![0; size.into()];
        if let Some(record) = &self.record {
            let start = u64::from(index) * MAX_QUEUE_SIZE;
            record.read_exact_at(&mut marks, start).unwrap();
        }
        marks
    }

    /// Records whether a request is in flight.
    fn mark(&self, index: u32, position: u16, size: u16, is_held: bool) {
        if let Some(record) = &self.record {
            let entry = u64::from(position % size);
            let place = u64::from(index) * MAX_QUEUE_SIZE + entry;
            record.write_all_at(&[is_held.into()], place).unwrap();
        }
    }

    /// Stops a queue after the completion of all requests in flight, and returns its position.
    pub(super) fn stop(&mut self, index: u32) -> u16 {
        let mut queue = self.running.remove(&index).unwrap();
        self.complete(index, &mut queue, 0);
        queue.position
    }

    /// Takes new requests, and completes them unless they have to stay in flight.
    pub(super) fn serve(&mut self) {
        let mut running = std::mem::take(&mut self.running);
        for (index, queue) in &mut running {
            let is_enabled = self.controls.enabled.lock().unwrap().contains(index);
            // A receive queue only provides buffers.
            let has_receive_queues = matches!(
                self.controls.service,
                Service::Network | Service::Console(_)
            );
            let is_receiving = has_receive_queues && index.is_multiple_of(2);
            if !is_enabled || is_receiving {
                continue;
            }
            // A read resets the event, and fails if there was none.
            let _ = std::io::Read::read(&mut &queue.notifications, &mut [0; 8]);
            loop {
                while let Some(chain) = queue.queue.pop().unwrap() {
                    self.mark(*index, queue.position, queue.queue.size(), true);
                    queue.held.push((queue.position, chain));
                    queue.position = queue.position.wrapping_add(1);
                }
                if !queue.queue.resume_notifications().unwrap() {
                    break;
                }
            }
            if !self.controls.holds_requests.load(Ordering::SeqCst) {
                self.complete(*index, queue, 0);
            } else if self.controls.returns_newest.swap(false, Ordering::SeqCst) {
                let others = queue.held.len() - 1;
                self.complete(*index, queue, others);
            }
            self.log_writes(*index, queue);
        }
        let held = running.values().map(|queue| queue.held.len()).sum();
        self.controls.held_count.store(held, Ordering::SeqCst);
        self.running = running;
    }

    /// Completes the newest requests in flight, except for the first `count`.
    fn complete(&self, index: u32, queue: &mut RunningQueue, count: usize) {
        while queue.held.len() > count {
            let (position, chain) = queue.held.pop().unwrap();
            let written = self.execute(&chain);
            queue.queue.complete(chain, written).unwrap();
            self.mark(index, position, queue.queue.size(), false);
            let completed = &self.controls.completed_count;
            completed.fetch_add(1, Ordering::SeqCst);
        }
        let interrupt = self.settings[&index].interrupt.as_ref();
        if queue.queue.publish().unwrap() {
            interrupt.unwrap().write_all(&1_u64.to_ne_bytes()).unwrap();
        }
        self.log_writes(index, queue);
    }

    /// Executes a request, and returns the number of written bytes.
    fn execute(&self, chain: &Chain) -> u32 {
        let memory = self.memory.as_ref().unwrap();
        match &self.controls.service {
            Service::Disk(content) => execute_on_disk(memory, chain, &mut content.lock().unwrap()),
            Service::Entropy(byte) => {
                let mut buffers = chain.writable();
                let size = buffers.size().as_usize();
                for _ in 0..size {
                    buffers.write(memory, byte).unwrap();
                }
                size.try_into().unwrap()
            }
            Service::Network => 0,
            Service::Console(text) => {
                let mut output = chain.readable();
                let mut bytes = vec![0; output.size().as_usize()];
                output.read_bytes(memory, &mut bytes).unwrap();
                text.lock().unwrap().extend(bytes);
                0
            }
        }
    }
}

/// Executes a request of a disk driver, and returns the number of written bytes.
fn execute_on_disk(memory: &GuestMemory, chain: &Chain, content: &mut [u8]) -> u32 {
    /// `VIRTIO_BLK_T_IN`.
    const READ: u32 = 0;
    /// `VIRTIO_BLK_T_OUT`.
    const WRITE: u32 = 1;
    let (mut from_guest, mut to_guest) = (chain.readable(), chain.writable());
    let kind: u32 = from_guest.read(memory).unwrap();
    let _priority: u32 = from_guest.read(memory).unwrap();
    let sector: u64 = from_guest.read(memory).unwrap();
    let start = usize::try_from(sector).unwrap() * SECTOR;
    // The last byte is the status, and zero stands for a success.
    let size = to_guest.size().as_usize() - 1;
    match kind {
        READ => {
            for byte in &content[start..start + size] {
                to_guest.write(memory, byte).unwrap();
            }
        }
        WRITE => {
            let size = from_guest.size().as_usize();
            let target = &mut content[start..start + size];
            from_guest.read_bytes(memory, target).unwrap();
        }
        _ => {
            let mut skipped = to_guest.take(ByteSize::from_usize(size)).unwrap();
            for _ in 0..size {
                skipped.write(memory, &0_u8).unwrap();
            }
        }
    }
    to_guest.write(memory, &0_u8).unwrap();
    u32::try_from(size + 1).unwrap()
}
