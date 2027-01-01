//! The expected answers of the server.

use std::collections::BTreeSet;
use std::fs::File;
use std::ops::Range;
use std::os::unix::fs::FileExt;

use kiln_memory_protocol::{
    FIRST_VERSION, Failure, KilnMessage, MemoryIdentity, Part, RECONNECTION_VERSION, ServerMessage,
    WINDOW,
};

use super::super::{Effect, PAGE_SIZE, content, has_bit, message_in, packet_of};
use super::{Parameters, SIZE, SNAPSHOT, Vm};

/// What a VM knows about its memory.
pub(super) struct Progress<'input> {
    /// The parameters of the memory.
    parameters: &'input Parameters,
    /// The expected answer to `hello`.
    welcome: Option<ServerMessage>,
    /// The maximum number of open offers.
    window: usize,
    /// The chunks that the server has provided.
    provided: BTreeSet<u64>,
    /// The chunks that the VM has reported as present.
    present: BTreeSet<u64>,
    /// The IDs of the open offers.
    offers: Vec<u64>,
    /// Whether the server has reported a failure.
    pub(super) has_failed: bool,
}

impl<'input> Progress<'input> {
    /// Returns the initial state after a first packet, and the effect of this packet.
    pub(super) fn new(parameters: &'input Parameters, packet: &[u8]) -> (Self, Effect) {
        let mut progress = Self {
            parameters,
            welcome: None,
            window: 0,
            provided: BTreeSet::new(),
            present: BTreeSet::new(),
            offers: Vec::new(),
            has_failed: false,
        };
        let effect = match message_in(packet) {
            Ok(KilnMessage::Hello {
                versions,
                snapshot,
                memory_bytes: SIZE,
                window: window @ 1..,
                ..
            }) if snapshot == SNAPSHOT => {
                progress.window = window.min(WINDOW);
                progress.welcome = progress.welcome_for(&versions);
                if progress.welcome.is_some() {
                    Effect::Continues
                } else {
                    Effect::Fails
                }
            }
            Ok(_) => Effect::Fails,
            Err(effect) => effect,
        };
        (progress, effect)
    }

    /// Returns the answer to a VM that supports these versions.
    fn welcome_for(&self, versions: &[u32]) -> Option<ServerMessage> {
        let (version, memory) =
            if self.parameters.has_identity && versions.contains(&RECONNECTION_VERSION) {
                let memory = MemoryIdentity {
                    memory_bytes: SIZE,
                    identity: SNAPSHOT.to_owned(),
                };
                (RECONNECTION_VERSION, Some(memory))
            } else {
                (FIRST_VERSION, None)
            };
        let is_supported = versions.contains(&version);
        is_supported.then_some(ServerMessage::Welcome { version, memory })
    }

    /// Returns the effect of a later packet.
    pub(super) fn effect_of(&mut self, packet: &[u8]) -> Effect {
        let is_valid = |part: &Part| part.positions(SIZE).is_some();
        let is_valid = match message_in(packet) {
            Ok(KilnMessage::Want(part)) => is_valid(&part),
            Ok(KilnMessage::Soon { ranges }) => ranges.iter().all(is_valid),
            Ok(KilnMessage::Present { ranges }) => {
                let ranges: Option<Vec<_>> =
                    ranges.iter().map(|part| part.positions(SIZE)).collect();
                for range in ranges.iter().flatten() {
                    self.skip(range);
                }
                ranges.is_some()
            }
            Ok(KilnMessage::Complete {}) => return Effect::Ends,
            Ok(_) => false,
            Err(effect) => return effect,
        };
        if is_valid {
            Effect::Continues
        } else {
            Effect::Fails
        }
    }

    /// Records the chunks within these positions as present.
    fn skip(&mut self, positions: &Range<u64>) {
        for chunk in 0..self.parameters.count() {
            let pages = self.parameters.pages(chunk);
            let is_within = positions.start <= pages.start * PAGE_SIZE
                && pages.end * PAGE_SIZE <= positions.end;
            if is_within {
                self.present.insert(chunk);
            }
        }
    }

    /// Checks all received messages.
    pub(super) fn examine(&mut self, vm: &mut Vm) {
        for (message, file) in vm.inbox.drain(..) {
            self.check(message, file);
        }
    }

    /// Checks a message.
    fn check(&mut self, message: ServerMessage, file: Option<File>) {
        assert!(!self.has_failed, "a message after a failure: {message:?}");
        match (message, file) {
            (ServerMessage::Failed(Failure { message }), None) => {
                assert!(!message.contains(char::is_control));
                self.has_failed = true;
            }
            (message, None) if self.welcome.is_some() => {
                assert_eq!(Some(message), self.welcome.take());
            }
            (ServerMessage::Zeros(part), None) => {
                let mut start = part.position / PAGE_SIZE;
                let end = start + part.size / PAGE_SIZE;
                while start < end {
                    let chunk = start / self.parameters.chunk_pages();
                    assert!(self.parameters.is_zero(chunk));
                    self.add(chunk);
                    start = self.parameters.pages(chunk).end;
                }
                assert_eq!(start, end, "the server has announced a part of a chunk");
            }
            (
                ServerMessage::Provide {
                    id,
                    position,
                    size,
                    offset,
                },
                Some(file),
            ) => {
                let chunk = position / PAGE_SIZE / self.parameters.chunk_pages();
                let pages = self.parameters.pages(chunk);
                let expected = Part::from(pages.start * PAGE_SIZE..pages.end * PAGE_SIZE);
                assert_eq!(Part { position, size }, expected);
                let mut loaded = vec![0; usize::try_from(size).unwrap()];
                file.read_exact_at(&mut loaded, offset).unwrap();
                assert!(
                    loaded == content(pages),
                    "chunk {chunk} has the wrong content"
                );
                if has_bit(self.parameters.in_file, chunk) {
                    assert!(file.write_at(&[0], 0).is_err(), "the memory is writable");
                }
                self.add(chunk);
                self.offers.push(id);
                assert!(self.offers.len() <= self.window);
            }
            other => unreachable!("{other:?}"),
        }
    }

    /// Records a provided chunk.
    fn add(&mut self, chunk: u64) {
        let is_new = self.provided.insert(chunk);
        assert!(is_new, "chunk {chunk} was provided twice");
    }

    /// Accepts this number of offers.
    pub(super) fn take(&mut self, vm: &mut Vm, count: usize) {
        for id in self.offers.drain(..count.min(self.offers.len())) {
            vm.send(&packet_of(&KilnMessage::Taken { id }), false);
        }
    }

    /// Requests the whole memory, and waits until no chunk is missing or the server has failed. The
    /// VM accepts offers only when the window is full, so the server always reaches the limit.
    pub(super) fn load(&mut self, vm: &mut Vm) {
        vm.send(&packet_of(&KilnMessage::Want(Part::from(0..SIZE))), false);
        loop {
            self.examine(vm);
            if self.offers.len() == self.window {
                self.take(vm, usize::MAX);
            }
            let mut chunks = 0..self.parameters.count();
            let has = |chunk| self.provided.contains(&chunk) || self.present.contains(&chunk);
            if self.has_failed || (self.welcome.is_none() && chunks.all(has)) {
                break;
            }
            let (message, file) = vm.next().unwrap();
            self.check(message, file);
        }
        assert!(!self.has_failed || self.parameters.failing().is_some());
    }
}
