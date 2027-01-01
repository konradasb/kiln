//! The memory blocks, and the operations on them.

use std::fmt::Debug;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_hypervisor::{HypervisorError, PluggableMemoryController};
use kiln_memory::{GuestMemory, PluggableRange, Plugged, RamRange};
use kiln_units::{ByteSize, GuestAddress};

use crate::held_blocks::Holds;
use crate::request::{Answer, BlockRange, Request};

/// An observer of the device. Its methods must not block.
pub trait RequestObserver: Debug + Send + Sync {
    /// The guest has reached the requested size, `plugged`. This method is called at most once per
    /// request of the host, and once more after each reboot in which the guest lost its blocks and
    /// plugged them again.
    fn request_fulfilled(&self, plugged: ByteSize);

    /// The host could neither change the memory nor restore its previous state
    /// ([`HypervisorError::MemoryNotRestored`]). The VM must end.
    fn memory_not_restored(&self, error: HypervisorError);
}

/// The last request of the host.
#[derive(Debug)]
struct Goal {
    /// The requested size.
    size: ByteSize,
    /// Whether the observer has not been notified of this request yet.
    is_awaited: bool,
}

/// The state of the memory blocks, with the requested size.
#[derive(Debug)]
pub(crate) struct Blocks {
    /// Guest memory, which stores the plugged blocks.
    memory: GuestMemory,
    /// Registers blocks with the hypervisor.
    controller: Arc<dyn PluggableMemoryController>,
    /// The range that can contain blocks.
    pluggable: PluggableRange,
    /// The size of all plugged blocks, in bytes. Only the task changes it. It always matches
    /// `memory`. Its accesses are relaxed, because the lock of `goal` orders those that matter.
    plugged: AtomicU64,
    /// The last request of the host.
    ///
    /// After every change of the goal or of `plugged`, the two are compared under this lock. The
    /// last comparison therefore includes both changes.
    goal: Mutex<Goal>,
    /// The holds that prevent changes of the blocks. This lock is taken before that of `goal`.
    holds: Holds,
    /// The observer for fulfilled requests.
    observer: Box<dyn RequestObserver>,
}

impl Blocks {
    /// Creates the state for the pluggable range of `memory`, if it has one.
    pub(crate) fn new(
        memory: GuestMemory,
        controller: Arc<dyn PluggableMemoryController>,
        requested: ByteSize,
        observer: Box<dyn RequestObserver>,
    ) -> Option<Self> {
        let pluggable = memory.pluggable()?;
        let plugged = memory.plugged_blocks().map(|block| block.size.as_u64());
        let plugged = plugged.sum();
        Some(Self {
            plugged: AtomicU64::new(plugged),
            goal: Mutex::new(Goal {
                size: requested,
                is_awaited: plugged != requested.as_u64(),
            }),
            holds: Holds::default(),
            observer,
            pluggable,
            controller,
            memory,
        })
    }

    /// Returns the range that can contain blocks.
    pub(crate) fn pluggable(&self) -> PluggableRange {
        self.pluggable
    }

    /// Returns the holds that prevent changes of the blocks.
    pub(crate) fn holds(&self) -> &Holds {
        &self.holds
    }

    /// Returns the requested size.
    pub(crate) fn requested(&self) -> ByteSize {
        self.goal().size
    }

    /// Changes the requested size.
    pub(crate) fn set_requested(&self, size: ByteSize) {
        let mut goal = self.goal();
        *goal = Goal {
            size,
            is_awaited: true,
        };
        self.tell_if_fulfilled(&mut goal);
    }

    /// Locks the last request.
    fn goal(&self) -> MutexGuard<'_, Goal> {
        self.goal.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notifies the observer if the guest has the requested size and the notification is pending.
    fn tell_if_fulfilled(&self, goal: &mut Goal) {
        if goal.is_awaited && goal.size == self.plugged() {
            goal.is_awaited = false;
            self.observer.request_fulfilled(goal.size);
        }
    }

    /// Returns the size of all plugged blocks.
    pub(crate) fn plugged(&self) -> ByteSize {
        ByteSize::from_bytes(self.plugged.load(Ordering::Relaxed))
    }

    /// Executes a request of the driver. Only one thread at a time may call this method.
    pub(crate) fn answer(&self, request: Request) -> Answer {
        let mut holds = self.holds.lock();
        if holds.are_held() && request.changes_blocks() {
            holds.note_refusal();
            return Answer::Busy;
        }
        let answer = match request {
            Request::Plug(blocks) => self.plug(blocks),
            Request::Unplug(blocks) => self.unplug(blocks),
            Request::UnplugAll => Some(self.unplug_each(self.memory.plugged_blocks())),
            Request::State(blocks) => self.state_of(blocks).map(|(_, state)| Answer::State(state)),
            Request::Unknown => None,
        };
        self.tell_if_fulfilled(&mut self.goal());
        answer.unwrap_or(Answer::Invalid)
    }

    /// Unplugs all blocks. No vCPU may run, and no driver may be active. The requested size remains
    /// the same, for the next driver.
    pub(crate) fn unplug_all(&self) -> Result<(), HypervisorError> {
        for block in self.memory.plugged_blocks() {
            self.unplug_one(block)?;
        }
        let mut goal = self.goal();
        // A guest that should have no blocks has nothing to do after the reboot.
        goal.is_awaited |= goal.size != ByteSize::ZERO;
        self.tell_if_fulfilled(&mut goal);
        Ok(())
    }

    /// Returns the address range and the state of blocks. Returns `None` if the range is invalid.
    fn state_of(&self, blocks: BlockRange) -> Option<(RamRange, Plugged)> {
        let block_size = self.pluggable.block_size.as_u64();
        let range = RamRange {
            start: blocks.start,
            size: ByteSize::from_bytes(block_size.checked_mul(blocks.count.into())?),
        };
        Some((range, self.memory.plugged(range).ok()?))
    }

    /// Plugs blocks. All of them must be unplugged.
    fn plug(&self, blocks: BlockRange) -> Option<Answer> {
        let (range, Plugged::Nowhere) = self.state_of(blocks)? else {
            return None;
        };
        let plugged = self.plugged().checked_add(range.size)?;
        if plugged > self.requested() {
            return Some(Answer::Refused);
        }
        for block in self.each(range) {
            if let Err(answer) = self.plug_or_answer(block) {
                // After `Busy`, the driver knows that none of the blocks is plugged. After
                // `Invalid`, Linux stops using the device.
                let plugged = self.each(range).take_while(|other| *other != block);
                return Some(match self.unplug_each(plugged) {
                    Answer::Done => answer,
                    _ => Answer::Invalid,
                });
            }
        }
        Some(Answer::Done)
    }

    /// Unplugs blocks. All of them must be plugged.
    fn unplug(&self, blocks: BlockRange) -> Option<Answer> {
        let (range, Plugged::Entirely) = self.state_of(blocks)? else {
            return None;
        };
        for block in self.each(range) {
            if let Err(answer) = self.unplug_or_answer(block) {
                // After `Busy`, the driver continues to use all blocks. After `Invalid`, Linux
                // stops using the device.
                let mut unplugged = self.each(range).take_while(|other| *other != block);
                let is_restored = unplugged.all(|block| self.plug_or_answer(block).is_ok());
                return Some(if is_restored { answer } else { Answer::Invalid });
            }
        }
        Some(Answer::Done)
    }

    /// Unplugs these blocks in order, and stops at the first error.
    fn unplug_each(&self, blocks: impl Iterator<Item = RamRange>) -> Answer {
        for block in blocks {
            if let Err(answer) = self.unplug_or_answer(block) {
                return answer;
            }
        }
        Answer::Done
    }

    /// Plugs one block, or returns the answer for the driver after an error.
    fn plug_or_answer(&self, block: RamRange) -> Result<(), Answer> {
        let plugged = self.plug_one(block);
        plugged.map_err(|error| self.answer_to_error("plug", block, error))
    }

    /// Unplugs one block, or returns the answer for the driver after an error.
    fn unplug_or_answer(&self, block: RamRange) -> Result<(), Answer> {
        let unplugged = self.unplug_one(block);
        unplugged.map_err(|error| self.answer_to_error("unplug", block, error))
    }

    /// Reports that the host cannot change a block, and returns the answer for the driver.
    fn answer_to_error(&self, action: &str, block: RamRange, error: HypervisorError) -> Answer {
        log::warn!(
            "cannot {action} the memory block at {}: {error}",
            block.start
        );
        if matches!(error, HypervisorError::MemoryNotRestored { .. }) {
            self.observer.memory_not_restored(error);
            return Answer::Invalid;
        }
        Answer::Busy
    }

    /// Plugs one block.
    fn plug_one(&self, block: RamRange) -> Result<(), HypervisorError> {
        self.memory.plug(block)?;
        if let Err(error) = self.controller.plug_memory(&self.memory, block) {
            // Otherwise the guest may still have access to the block.
            if !matches!(error, HypervisorError::MemoryNotRestored { .. }) {
                self.memory.unplug(block)?;
            }
            return Err(error);
        }
        let size = block.size.as_u64();
        self.plugged.fetch_add(size, Ordering::Relaxed);
        Ok(())
    }

    /// Unplugs one block. The hypervisor removes it first, so the guest cannot access freed host
    /// memory.
    fn unplug_one(&self, block: RamRange) -> Result<(), HypervisorError> {
        self.controller.unplug_memory(block)?;
        // This fails only for a range that does not consist of blocks. If the host cannot free the
        // memory, the block is unplugged nevertheless.
        self.memory.unplug(block)?;
        let size = block.size.as_u64();
        self.plugged.fetch_sub(size, Ordering::Relaxed);
        Ok(())
    }

    /// Returns the blocks of a range that is aligned to the block size.
    fn each(&self, range: RamRange) -> impl Iterator<Item = RamRange> {
        let size = self.pluggable.block_size;
        let next = move |start: &GuestAddress| start.checked_add(size);
        let end = range.start.checked_add(range.size);
        std::iter::successors(Some(range.start), next)
            .take_while(move |start| Some(*start) < end)
            .map(move |start| RamRange { start, size })
    }
}
